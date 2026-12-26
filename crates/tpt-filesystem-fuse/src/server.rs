// SPDX-License-Identifier: MIT OR Apache-2.0
//! Request dispatcher: applies FUSE requests to a volume and builds the replies.
//!
//! Generic over the device, so the whole protocol path runs in memory under test. The
//! clock is injected so timestamps are deterministic in tests. Each request sets the
//! caller's uid and gid as the credentials for its operation.

use alloc::string::String;
use alloc::vec::Vec;

use tpt_filesystem_core::Error;
use tpt_filesystem_core::block::BlockDevice;
use tpt_filesystem_core::inode::{self, FileType as CoreType};
use tpt_filesystem_core::layout::put_u32;
use tpt_filesystem_core::permissions::{self, Credentials};
use tpt_filesystem_core::volume::Volume;

use crate::attr::{self, Kind, NodeAttr, to_core, to_fuse};
use crate::errno;
use crate::protocol::{self as p, InHeader, op, setattr};

type Res = Result<Vec<u8>, i32>;

/// Bytes in a `fuse_ioctl_in` header, before any input data.
const IOCTL_IN_LEN: usize = 32;
/// Bytes in a `fuse_ioctl_out` header, before any output data.
const IOCTL_OUT_LEN: usize = 16;
/// `FS_IOC_GETFLAGS` and `FS_IOC_SETFLAGS`, without their size bits.
const FS_IOC_GETFLAGS: u32 = 0x6601;
const FS_IOC_SETFLAGS: u32 = 0x6602;
/// `FS_IOC_FSGETXATTR` and `FS_IOC_FSSETXATTR` (`lsattr` and `chattr` use these in newer
/// e2fsprogs), without their size bits.
const FS_IOC_FSGETXATTR: u32 = 0x581F;
const FS_IOC_FSSETXATTR: u32 = 0x5820;
/// `sizeof(struct fsxattr)`.
const FSXATTR_LEN: usize = 28;
/// `FS_XFLAG_*` bits used by `struct fsxattr`.
const FS_XFLAG_IMMUTABLE: u32 = 0x0000_0008;
const FS_XFLAG_APPEND: u32 = 0x0000_0010;
const FS_XFLAG_NODUMP: u32 = 0x0000_0080;
/// Every `FS_XFLAG_*` bit this filesystem stores.
const KNOWN_XFLAGS: u32 = FS_XFLAG_IMMUTABLE | FS_XFLAG_APPEND | FS_XFLAG_NODUMP;
/// `whence` values for `lseek` that the kernel passes to the driver (`<unistd.h>` values).
const SEEK_DATA: u32 = 3;
const SEEK_HOLE: u32 = 4;

fn core<T>(result: tpt_filesystem_core::Result<T>) -> Result<T, i32> {
    result.map_err(errno::of)
}

fn text(body: &[u8]) -> Result<(&str, &[u8]), i32> {
    p::cstr(body).ok_or(errno::EINVAL)
}

fn arg_u32(body: &[u8], off: usize) -> Result<u32, i32> {
    p::u32_at(body, off).ok_or(errno::EINVAL)
}

/// Reads a timestamp given as seconds at `sec_off` and nanoseconds at `nsec_off`, and
/// returns it in nanoseconds, the unit the volume stores.
fn time_ns(body: &[u8], sec_off: usize, nsec_off: usize) -> Result<u64, i32> {
    let secs = arg_u64(body, sec_off)?;
    let nanos = arg_u32(body, nsec_off)?;
    Ok(secs
        .saturating_mul(1_000_000_000)
        .saturating_add(u64::from(nanos)))
}

fn arg_u64(body: &[u8], off: usize) -> Result<u64, i32> {
    p::u64_at(body, off).ok_or(errno::EINVAL)
}

/// Serves FUSE requests from one volume.
pub struct Server<D: BlockDevice> {
    vol: Volume<D>,
    block_size: u64,
    clock: fn() -> u64,
}

impl<D: BlockDevice> Server<D> {
    /// Serves `vol`. `clock` supplies timestamps in nanoseconds.
    pub fn new(vol: Volume<D>, clock: fn() -> u64) -> Self {
        let block_size = vol.block_size() as u64;
        Self {
            vol,
            block_size,
            clock,
        }
    }

    /// Returns the volume, for example to release its device after unmounting.
    pub fn into_volume(self) -> Volume<D> {
        self.vol
    }

    /// Handles one request and returns the reply, or `None` if the kernel expects none.
    pub fn handle(&mut self, buf: &[u8]) -> Option<Vec<u8>> {
        let h = p::in_header(buf)?;
        let end = (h.len as usize).clamp(p::IN_HEADER_LEN, buf.len());
        let body = &buf[p::IN_HEADER_LEN..end];
        match h.opcode {
            op::FORGET | op::BATCH_FORGET => None,
            op::DESTROY => {
                // Unmounting: make everything durable.
                let _ = self.vol.sync();
                None
            }
            op::INIT => Some(match arg_u32(body, 0) {
                Ok(_) => p::reply(h.unique, &p::init_bytes()),
                Err(e) => p::reply_error(h.unique, e),
            }),
            _ => Some(match self.dispatch(&h, body) {
                Ok(bytes) => p::reply(h.unique, &bytes),
                Err(e) => p::reply_error(h.unique, e),
            }),
        }
    }

    fn dispatch(&mut self, h: &InHeader, body: &[u8]) -> Res {
        self.vol.set_credentials(Credentials::new(h.uid, h.gid));
        let ino = to_core(h.nodeid);
        let now = (self.clock)();
        match h.opcode {
            op::LOOKUP => {
                let (name, _) = text(body)?;
                let entry = core(self.vol.lookup(ino, name))?.ok_or(errno::ENOENT)?;
                self.entry(entry.inode)
            }
            op::GETATTR => self.attr_out(ino),
            op::SETATTR => self.setattr(ino, body, now, (h.uid, h.gid)),
            op::IOCTL => self.ioctl(ino, body, now),
            op::LSEEK => {
                let offset = arg_u64(body, 8)?;
                if (offset as i64) < 0 {
                    return Err(errno::EINVAL);
                }
                let whence = arg_u32(body, 16)?;
                let found = match whence {
                    SEEK_DATA => core(self.vol.seek_data(ino, offset))?,
                    SEEK_HOLE => core(self.vol.seek_hole(ino, offset))?,
                    _ => return Err(errno::EINVAL),
                };
                let pos = found.ok_or(errno::ENXIO)?;
                Ok(pos.to_le_bytes().to_vec())
            }
            op::READLINK => Ok(core(self.vol.readlink(ino))?.into_bytes()),
            op::SYMLINK => {
                let (name, rest) = text(body)?;
                let (target, _) = text(rest)?;
                let new = core(self.vol.symlink(ino, name, target, now))?;
                self.entry(new)
            }
            op::MKNOD => {
                let mode = arg_u32(body, 0)?;
                let rdev = arg_u32(body, 4)?;
                let umask = arg_u32(body, 8)?;
                let (name, _) = text(&body[16..])?;
                let kind = CoreType::from_mode(mode).ok_or(errno::EINVAL)?;
                let perm = mode & !umask & 0o7777;
                let new = match kind {
                    CoreType::Regular => core(self.vol.create(ino, name, kind, perm, now))?,
                    _ => core(self.vol.mknod(ino, name, kind, perm, u64::from(rdev), now))?,
                };
                self.entry(new)
            }
            op::MKDIR => {
                let mode = arg_u32(body, 0)?;
                let umask = arg_u32(body, 4)?;
                let (name, _) = text(&body[8..])?;
                let new = core(self.vol.create(
                    ino,
                    name,
                    CoreType::Directory,
                    mode & !umask & 0o7777,
                    now,
                ))?;
                self.entry(new)
            }
            op::UNLINK => {
                let (name, _) = text(body)?;
                // A file held open (see OPEN) keeps its data until RELEASE.
                core(self.vol.unlink(ino, name, now))?;
                Ok(Vec::new())
            }
            op::RMDIR => {
                let (name, _) = text(body)?;
                core(self.vol.rmdir(ino, name, now))?;
                Ok(Vec::new())
            }
            op::RENAME => {
                let newdir = to_core(arg_u64(body, 0)?);
                let (name, rest) = text(&body[8..])?;
                let (newname, _) = text(rest)?;
                core(self.vol.rename(ino, name, newdir, newname, now))?;
                Ok(Vec::new())
            }
            op::LINK => {
                let target = to_core(arg_u64(body, 0)?);
                let (name, _) = text(&body[8..])?;
                core(self.vol.link(ino, name, target, now))?;
                self.entry(target)
            }
            op::OPEN => {
                let node = core(self.vol.getattr(ino))?.ok_or(errno::ENOENT)?;
                if node.is_dir() {
                    return Err(errno::EISDIR);
                }
                // Held until RELEASE, so an unlink while the file is open keeps its data.
                core(self.vol.hold(ino))?;
                Ok(p::open_bytes(0).to_vec())
            }
            op::READ => {
                let offset = arg_u64(body, 8)?;
                let size = arg_u32(body, 16)? as usize;
                core(self.vol.read(ino, offset, size))
            }
            op::WRITE => {
                let offset = arg_u64(body, 8)?;
                let data = body.get(40..).ok_or(errno::EINVAL)?;
                let written = core(self.vol.write(ino, offset, data, now))?;
                Ok(p::write_bytes(written as u32).to_vec())
            }
            op::STATFS => Ok(p::statfs_bytes(
                self.vol.total_blocks(),
                self.vol.free_blocks(),
                self.block_size as u32,
            )
            .to_vec()),
            op::RELEASE => {
                core(self.vol.unhold(ino))?;
                core(self.vol.sync())?;
                Ok(Vec::new())
            }
            op::FSYNC => {
                core(self.vol.sync())?;
                Ok(Vec::new())
            }
            // A directory fsync makes its name changes durable, so it checkpoints like fsync.
            op::FSYNCDIR => {
                core(self.vol.sync())?;
                Ok(Vec::new())
            }
            op::FLUSH | op::RELEASEDIR => Ok(Vec::new()),
            op::OPENDIR => {
                let node = core(self.vol.getattr(ino))?.ok_or(errno::ENOENT)?;
                if !node.is_dir() {
                    return Err(errno::ENOTDIR);
                }
                Ok(p::open_bytes(0).to_vec())
            }
            op::READDIR => self.readdir(ino, body),
            op::SETXATTR => {
                let size = arg_u32(body, 0)? as usize;
                let (name, rest) = text(&body[8..])?;
                let value = rest.get(..size).ok_or(errno::EINVAL)?;
                core(self.vol.setxattr(ino, name, value, now))?;
                Ok(Vec::new())
            }
            op::GETXATTR => {
                let size = arg_u32(body, 0)?;
                let (name, _) = text(&body[8..])?;
                let value = match self.vol.getxattr(ino, name) {
                    Ok(value) => value,
                    Err(Error::NotFound) => return Err(errno::ENODATA),
                    Err(e) => return Err(errno::of(e)),
                };
                xattr_reply(&value, size)
            }
            op::LISTXATTR => {
                let size = arg_u32(body, 0)?;
                let mut bytes = Vec::new();
                for name in core(self.vol.listxattr(ino))? {
                    bytes.extend_from_slice(name.as_bytes());
                    bytes.push(0);
                }
                xattr_reply(&bytes, size)
            }
            op::REMOVEXATTR => {
                let (name, _) = text(body)?;
                match self.vol.removexattr(ino, name, now) {
                    Ok(()) => Ok(Vec::new()),
                    Err(Error::NotFound) => Err(errno::ENODATA),
                    Err(e) => Err(errno::of(e)),
                }
            }
            op::ACCESS => {
                // The mask is R_OK (4), W_OK (2) and X_OK (1), as in access(2). Zero only checks
                // that the inode exists. The kernel asks here for each permission check on this
                // mount, because permissions are enforced by the filesystem.
                let mask = arg_u32(body, 0)?;
                let mut want = 0;
                if mask & 4 != 0 {
                    want |= permissions::READ;
                }
                if mask & 2 != 0 {
                    want |= permissions::WRITE;
                }
                if mask & 1 != 0 {
                    want |= permissions::EXECUTE;
                }
                core(self.vol.access(ino, want))?;
                Ok(Vec::new())
            }
            op::CREATE => {
                let mode = arg_u32(body, 4)?;
                let umask = arg_u32(body, 8)?;
                let (name, _) = text(&body[16..])?;
                let new = core(self.vol.create(
                    ino,
                    name,
                    CoreType::Regular,
                    mode & !umask & 0o7777,
                    now,
                ))?;
                core(self.vol.hold(new))?;
                let mut out = self.entry(new)?;
                out.extend_from_slice(&p::open_bytes(0));
                Ok(out)
            }
            _ => Err(errno::ENOSYS),
        }
    }

    /// Attributes of inode `ino`, as FUSE reports them.
    fn attr(&mut self, ino: u64) -> Result<NodeAttr, i32> {
        let node = core(self.vol.getattr(ino))?.ok_or(errno::ENOENT)?;
        let rdev = match CoreType::from_mode(node.mode) {
            Some(CoreType::CharDevice | CoreType::BlockDevice) => {
                core(self.vol.device_number(ino))?
            }
            _ => 0,
        };
        attr::node_attr(&node, self.block_size, rdev).ok_or(errno::EIO)
    }

    fn entry(&mut self, ino: u64) -> Res {
        let a = self.attr(ino)?;
        Ok(p::entry_bytes(&a, self.block_size as u32).to_vec())
    }

    fn attr_out(&mut self, ino: u64) -> Res {
        let a = self.attr(ino)?;
        Ok(p::attr_out_bytes(&a, self.block_size as u32).to_vec())
    }

    fn setattr(&mut self, ino: u64, body: &[u8], now: u64, caller: (u32, u32)) -> Res {
        let valid = arg_u32(body, 0)?;
        let node = core(self.vol.getattr(ino))?.ok_or(errno::ENOENT)?;
        if valid & setattr::SIZE != 0 {
            let size = arg_u64(body, 16)?;
            // With a file handle (ftruncate), permission was checked when the file was opened.
            if valid & setattr::FH != 0 {
                core(self.vol.truncate_open_file(ino, size, now))?;
            } else {
                core(self.vol.truncate(ino, size, now))?;
            }
        }
        if valid & setattr::MODE != 0 {
            let mode = arg_u32(body, 68)?;
            core(self.vol.set_mode(ino, mode & 0o7777, now))?;
        }
        // A time is explicit when its ATIME/MTIME bit is set without the _NOW bit. Explicit
        // times are the owner's to set. "Now" needs only write permission, as UTIME_NOW does.
        let explicit_atime = valid & setattr::ATIME != 0 && valid & setattr::ATIME_NOW == 0;
        let explicit_mtime = valid & setattr::MTIME != 0 && valid & setattr::MTIME_NOW == 0;
        if explicit_atime || explicit_mtime {
            let atime = if explicit_atime {
                Some(time_ns(body, 32, 56)?)
            } else {
                (valid & setattr::ATIME_NOW != 0).then_some(now)
            };
            let mtime = if explicit_mtime {
                Some(time_ns(body, 40, 60)?)
            } else {
                (valid & setattr::MTIME_NOW != 0).then_some(now)
            };
            core(self.vol.set_times(ino, atime, mtime, now))?;
        } else {
            let atime = valid & setattr::ATIME_NOW != 0;
            let mtime = valid & setattr::MTIME_NOW != 0;
            if atime || mtime {
                core(self.vol.set_times_to_now(ino, atime, mtime, now))?;
            }
        }
        if valid & (setattr::UID | setattr::GID) != 0 {
            let uid = if valid & setattr::UID != 0 {
                arg_u32(body, 76)?
            } else {
                node.uid
            };
            let gid = if valid & setattr::GID != 0 {
                arg_u32(body, 80)?
            } else {
                node.gid
            };
            // The kernel has already checked that a caller may give the file to this group
            // (default_permissions). The driver cannot see the caller's supplementary groups,
            // so the group is taken as the caller's for this one change.
            if valid & setattr::GID != 0 {
                let groups = [gid];
                if let Ok(creds) = Credentials::new(caller.0, caller.1).with_groups(&groups) {
                    self.vol.set_credentials(creds);
                }
            }
            core(self.vol.chown(ino, uid, gid, now))?;
        }
        self.attr_out(ino)
    }

    /// The attribute-flag ioctls, FS_IOC_GETFLAGS and FS_IOC_SETFLAGS, which lsattr and chattr
    /// use. Their argument is a `long`: 8 bytes on 64-bit Linux and 4 on 32-bit, and the
    /// command number carries that size, so both widths are accepted.
    ///
    /// The request is the fixed `fuse_ioctl_in` header, then the input data. The reply is a
    /// 16-byte `fuse_ioctl_out` header, then the output data.
    fn ioctl(&mut self, ino: u64, body: &[u8], now: u64) -> Res {
        let cmd = arg_u32(body, 12)?;
        let in_size = arg_u32(body, 24)? as usize;
        let out_size = arg_u32(body, 28)? as usize;
        let data = body.get(IOCTL_IN_LEN..).ok_or(errno::EINVAL)?;
        match cmd & 0xFFFF {
            FS_IOC_GETFLAGS | FS_IOC_SETFLAGS => {
                // The command encodes the width of the argument (4 for `int`, 8 for `long`). The
                // kernel's buffer can be smaller than that: lsattr and chattr pass 4 bytes under
                // an 8-byte command. So the transfer is the smaller of the two.
                let encoded = ((cmd >> 16) & 0x3FFF) as usize;
                let get = cmd & 0xFFFF == FS_IOC_GETFLAGS;
                let width = if get { out_size } else { in_size }.min(encoded);
                if width != 4 && width != 8 {
                    return Err(errno::EINVAL);
                }
                if get {
                    let flags = core(self.vol.getattr(ino))?.ok_or(errno::ENOENT)?.flags;
                    Ok(ioctl_reply(&u64::from(flags).to_le_bytes()[..width]))
                } else {
                    set_flag_bytes(&mut self.vol, ino, data, width, now)?;
                    Ok(ioctl_reply(&[]))
                }
            }
            FS_IOC_FSGETXATTR => {
                // `struct fsxattr` (28 bytes); only the flags word is meaningful here.
                let flags = core(self.vol.getattr(ino))?.ok_or(errno::ENOENT)?.flags;
                let mut xattr = [0u8; FSXATTR_LEN];
                xattr[..4].copy_from_slice(&xflags_of(flags).to_le_bytes());
                Ok(ioctl_reply(&xattr[..out_size.min(FSXATTR_LEN)]))
            }
            FS_IOC_FSSETXATTR => {
                let word = data.get(..4).ok_or(errno::EINVAL)?;
                let xflags = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
                // A bit this build does not store is refused, not dropped, so a caller never
                // believes a flag was set when it was not.
                if xflags & !KNOWN_XFLAGS != 0 {
                    return Err(errno::EINVAL);
                }
                let flags = flags_of(xflags);
                core(self.vol.set_flags(ino, flags, now))?;
                Ok(ioctl_reply(&[]))
            }
            _ => Err(errno::ENOTTY),
        }
    }

    fn readdir(&mut self, ino: u64, body: &[u8]) -> Res {
        let offset = arg_u64(body, 8)?;
        let size = arg_u32(body, 16)? as usize;
        let node = core(self.vol.getattr(ino))?.ok_or(errno::ENOENT)?;
        if !node.is_dir() {
            return Err(errno::ENOTDIR);
        }

        // "." and ".." come first. ".." is the directory itself, since directories store
        // no parent pointer.
        let self_ino = to_fuse(ino);
        let mut entries: Vec<(u64, u32, String)> = alloc::vec![
            (self_ino, p::dirent_type(Kind::Directory), String::from(".")),
            (
                self_ino,
                p::dirent_type(Kind::Directory),
                String::from("..")
            ),
        ];
        for entry in core(self.vol.readdir(ino))? {
            let dtype = p::dirent_type(Kind::of(entry.file_type));
            entries.push((to_fuse(entry.inode), dtype, entry.name));
        }

        let mut out = Vec::new();
        for (i, (fuse_ino, dtype, name)) in entries.iter().enumerate().skip(offset as usize) {
            let record = p::dirent_bytes(*fuse_ino, (i + 1) as u64, *dtype, name);
            if out.len() + record.len() > size {
                break;
            }
            out.extend_from_slice(&record);
        }
        Ok(out)
    }
}

/// Replies to an xattr request. A zero `size` asks for the length only.
/// The reply to an ioctl that returns `data`: an empty `fuse_ioctl_out` with one output
/// vector, then the data.
fn ioctl_reply(data: &[u8]) -> Vec<u8> {
    let mut reply = alloc::vec![0u8; IOCTL_OUT_LEN];
    put_u32(&mut reply, 12, 1); // one output vector
    reply.extend_from_slice(data);
    reply
}

/// Applies the low `width` bytes of `data` as attribute flags.
fn set_flag_bytes(
    vol: &mut Volume<impl BlockDevice>,
    ino: u64,
    data: &[u8],
    width: usize,
    now: u64,
) -> Result<(), i32> {
    if data.len() < width {
        return Err(errno::EINVAL);
    }
    let mut value = [0u8; 8];
    value[..width].copy_from_slice(&data[..width]);
    let flags = u64::from_le_bytes(value) as u32;
    core(vol.set_flags(ino, flags, now))
}

/// Linux's `FS_XFLAG_*` bits for the attribute flags this filesystem stores. Immutable,
/// append-only and no-dump are the same bits as `FS_IMMUTABLE_FL` and friends, but in the
/// `fsxattr` word they sit at different positions.
fn xflags_of(flags: u32) -> u32 {
    let mut x = 0;
    if flags & inode::FLAG_IMMUTABLE != 0 {
        x |= FS_XFLAG_IMMUTABLE;
    }
    if flags & inode::FLAG_APPEND_ONLY != 0 {
        x |= FS_XFLAG_APPEND;
    }
    if flags & inode::FLAG_NODUMP != 0 {
        x |= FS_XFLAG_NODUMP;
    }
    x
}

/// The inverse of [`xflags_of`], for bits in [`KNOWN_XFLAGS`]. The caller refuses other bits.
fn flags_of(xflags: u32) -> u32 {
    let mut f = 0;
    if xflags & FS_XFLAG_IMMUTABLE != 0 {
        f |= inode::FLAG_IMMUTABLE;
    }
    if xflags & FS_XFLAG_APPEND != 0 {
        f |= inode::FLAG_APPEND_ONLY;
    }
    if xflags & FS_XFLAG_NODUMP != 0 {
        f |= inode::FLAG_NODUMP;
    }
    f
}

fn xattr_reply(data: &[u8], size: u32) -> Res {
    if size == 0 {
        Ok(p::xattr_size_bytes(data.len() as u32).to_vec())
    } else if data.len() > size as usize {
        Err(errno::ERANGE)
    } else {
        Ok(data.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{IN_HEADER_LEN, OUT_HEADER_LEN};
    use tpt_filesystem_core::block::MemDevice;
    use tpt_filesystem_core::inode::S_IFREG;
    use tpt_filesystem_core::layout::{get_u32, get_u64, put_u32, put_u64};
    use tpt_filesystem_core::mkfs::{FormatOptions, format};

    const FUSE_ROOT: u64 = 1;
    const ROOT_CALLER: u32 = 0;
    const USER: u32 = 1000;

    fn clock() -> u64 {
        1_000_000_000
    }

    fn server() -> Server<MemDevice> {
        let mut dev = MemDevice::new(1 << 20);
        format(
            &mut dev,
            &FormatOptions {
                block_size: 1024,
                uuid: [1; 16],
                dir_hash_key: [2; 16],
                creation_time: 0,
                log_blocks: 16,
            },
        )
        .unwrap();
        let mut vol = Volume::open(dev).unwrap();
        vol.create_root(0).unwrap();
        // Let the test user create files in the root.
        vol.set_mode(tpt_filesystem_core::inode::ROOT_INODE, 0o777, 0)
            .unwrap();
        Server::new(vol, clock)
    }

    fn request(opcode: u32, nodeid: u64, uid: u32, body: &[u8]) -> Vec<u8> {
        let total = IN_HEADER_LEN + body.len();
        let mut buf = alloc::vec![0u8; total];
        put_u32(&mut buf, 0, total as u32);
        put_u32(&mut buf, 4, opcode);
        put_u64(&mut buf, 8, 7);
        put_u64(&mut buf, 16, nodeid);
        put_u32(&mut buf, 24, uid);
        put_u32(&mut buf, 28, 100);
        buf[IN_HEADER_LEN..].copy_from_slice(body);
        buf
    }

    /// Sends a request and returns the reply's error code and body.
    fn call(s: &mut Server<MemDevice>, req: Vec<u8>) -> (i32, Vec<u8>) {
        let reply = s.handle(&req).expect("a reply");
        assert_eq!(get_u64(&reply, 8), 7, "unique is echoed");
        (get_u32(&reply, 4) as i32, reply[OUT_HEADER_LEN..].to_vec())
    }

    fn cname(name: &str) -> Vec<u8> {
        let mut out = name.as_bytes().to_vec();
        out.push(0);
        out
    }

    /// Body for CREATE or MKDIR-like requests: header fields, then the name.
    fn create_body(mode: u32, umask: u32, name: &str) -> Vec<u8> {
        let mut body = alloc::vec![0u8; 16];
        put_u32(&mut body, 0, 0); // flags
        put_u32(&mut body, 4, mode);
        put_u32(&mut body, 8, umask);
        body.extend_from_slice(&cname(name));
        body
    }

    fn entry_nodeid(body: &[u8]) -> u64 {
        get_u64(body, 0)
    }

    fn attr_mode(attr_out: &[u8]) -> u32 {
        get_u32(attr_out, 16 + 60)
    }

    fn lookup(s: &mut Server<MemDevice>, parent: u64, name: &str) -> (i32, Vec<u8>) {
        call(s, request(op::LOOKUP, parent, ROOT_CALLER, &cname(name)))
    }

    #[test]
    fn init_negotiates_the_kernel_abi() {
        let mut s = server();
        let mut body = [0u8; 16];
        put_u32(&mut body, 0, 7);
        put_u32(&mut body, 4, 38);
        let (err, out) = call(&mut s, request(op::INIT, 0, 0, &body));
        assert_eq!(err, 0);
        assert_eq!(get_u32(&out, 0), p::KERNEL_MAJOR);
        assert_eq!(get_u32(&out, 4), p::KERNEL_MINOR);
    }

    fn ioctl_body(cmd: u32, out_size: u32, data: &[u8]) -> Vec<u8> {
        let mut body = alloc::vec![0u8; 32];
        put_u32(&mut body, 12, cmd);
        put_u32(&mut body, 24, data.len() as u32);
        put_u32(&mut body, 28, out_size);
        body.extend_from_slice(data);
        body
    }

    #[test]
    fn attribute_flags_round_trip_through_the_ioctls() {
        let mut s = server();
        let (err, entry) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "f"),
            ),
        );
        assert_eq!(err, 0);
        let file = entry_nodeid(&entry);
        let get = |s: &mut Server<MemDevice>, width: u32| {
            let cmd = (width << 16) | 0x8000_0000 | 0x6601;
            let (err, body) = call(
                s,
                request(op::IOCTL, file, ROOT_CALLER, &ioctl_body(cmd, width, &[])),
            );
            assert_eq!(err, 0);
            // The reply is the 16-byte ioctl header, then the flags.
            assert_eq!(get_u32(&body, 0), 0, "ioctl result");
            u64::from(get_u32(&body, 16))
        };
        assert_eq!(get(&mut s, 8), 0);

        // Set immutable (0x10) with the 8-byte argument.
        let set = |s: &mut Server<MemDevice>, width: u32, flags: u64| {
            let cmd = (width << 16) | 0x4000_0000 | 0x6602;
            let data = flags.to_le_bytes();
            call(
                s,
                request(
                    op::IOCTL,
                    file,
                    ROOT_CALLER,
                    &ioctl_body(cmd, 0, &data[..width as usize]),
                ),
            )
        };
        assert_eq!(set(&mut s, 8, 0x10).0, 0);
        assert_eq!(get(&mut s, 8), 0x10);

        // An immutable file refuses a write, even from root.
        let write = write_body(0, b"x");
        let (err, _) = call(&mut s, request(op::WRITE, file, ROOT_CALLER, &write));
        assert_eq!(
            err,
            -errno::EPERM,
            "immutable files give EPERM, as on Linux"
        );

        // Clearing the flag lets the write through again.
        assert_eq!(set(&mut s, 8, 0).0, 0);
        assert_eq!(get(&mut s, 8), 0);
        let (err, _) = call(&mut s, request(op::WRITE, file, ROOT_CALLER, &write));
        assert_eq!(err, 0);

        // The 4-byte form, used by 32-bit kernels, sets the no-dump flag (0x40).
        assert_eq!(set(&mut s, 4, 0x40).0, 0);
        assert_eq!(get(&mut s, 4), 0x40);

        // Any other ioctl is not ours.
        let tcgets = 0x5401;
        let (err, _) = call(
            &mut s,
            request(op::IOCTL, file, ROOT_CALLER, &ioctl_body(tcgets, 8, &[])),
        );
        assert_eq!(err, -errno::ENOTTY);
    }

    #[test]
    fn fsxattr_ioctls_round_trip_the_attribute_flags() {
        let mut s = server();
        let (err, entry) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "fx"),
            ),
        );
        assert_eq!(err, 0);
        let file = entry_nodeid(&entry);

        // FS_IOC_FSGETXATTR: the reply is the ioctl header, then the 28-byte fsxattr.
        let get = |s: &mut Server<MemDevice>| {
            let cmd = (28 << 16) | 0x8000_0000 | 0x581f;
            let (err, body) = call(
                s,
                request(op::IOCTL, file, ROOT_CALLER, &ioctl_body(cmd, 28, &[])),
            );
            assert_eq!(err, 0);
            get_u32(&body, 16)
        };
        assert_eq!(get(&mut s), 0);

        // FS_IOC_FSSETXATTR sets immutable (FS_XFLAG_IMMUTABLE, 0x8).
        let mut fsx = alloc::vec![0u8; 28];
        put_u32(&mut fsx, 0, 0x8);
        let cmd = (28 << 16) | 0x4000_0000 | 0x5820;
        assert_eq!(
            call(
                &mut s,
                request(op::IOCTL, file, ROOT_CALLER, &ioctl_body(cmd, 0, &fsx))
            )
            .0,
            0
        );
        assert_eq!(get(&mut s), 0x8);

        let (err, _) = call(
            &mut s,
            request(op::WRITE, file, ROOT_CALLER, &write_body(0, b"x")),
        );
        assert_eq!(err, -errno::EPERM);

        // A bit this build does not know is refused, and nothing changes.
        put_u32(&mut fsx, 0, 0x8 | 0x4000_0000);
        assert_eq!(
            call(
                &mut s,
                request(op::IOCTL, file, ROOT_CALLER, &ioctl_body(cmd, 0, &fsx))
            )
            .0,
            -errno::EINVAL
        );
        assert_eq!(get(&mut s), 0x8);
    }

    #[test]
    fn an_open_file_survives_unlink_until_release() {
        let mut s = server();
        let (err, entry) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "gone"),
            ),
        );
        assert_eq!(err, 0);
        let file = entry_nodeid(&entry);
        assert_eq!(
            call(
                &mut s,
                request(op::WRITE, file, ROOT_CALLER, &write_body(0, b"hello"))
            )
            .0,
            0
        );

        // Unlink while the handle from CREATE is still open.
        let (err, _) = call(
            &mut s,
            request(op::UNLINK, FUSE_ROOT, ROOT_CALLER, &cname("gone")),
        );
        assert_eq!(err, 0);
        let mut read = alloc::vec![0u8; 40];
        put_u32(&mut read, 16, 5);
        let (err, data) = call(&mut s, request(op::READ, file, ROOT_CALLER, &read));
        assert_eq!(err, 0);
        assert_eq!(data, b"hello", "the open file still reads");

        // Release the handle: the file goes with its last reference.
        assert_eq!(
            call(&mut s, request(op::RELEASE, file, ROOT_CALLER, &[0u8; 16])).0,
            0
        );
        assert_eq!(
            call(&mut s, request(op::READ, file, ROOT_CALLER, &read)).0,
            -errno::ENOENT
        );
    }

    #[test]
    fn create_write_read_round_trip_with_umask() {
        let mut s = server();
        let (err, entry) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100666, 0o022, "a.txt"),
            ),
        );
        assert_eq!(err, 0);
        let file = entry_nodeid(&entry);
        assert_ne!(file, 0);
        // In an entry reply the attributes start at offset 40, so the mode is at 40 + 60.
        assert_eq!(get_u32(&entry, 40 + 60), S_IFREG | 0o644, "umask applied");

        let mut write = alloc::vec![0u8; 40];
        put_u64(&mut write, 8, 0); // offset
        write.extend_from_slice(b"hello");
        let (err, written) = call(&mut s, request(op::WRITE, file, ROOT_CALLER, &write));
        assert_eq!(err, 0);
        assert_eq!(get_u32(&written, 0), 5);

        let mut read = alloc::vec![0u8; 40];
        put_u64(&mut read, 8, 0);
        put_u32(&mut read, 16, 5);
        let (err, data) = call(&mut s, request(op::READ, file, ROOT_CALLER, &read));
        assert_eq!(err, 0);
        assert_eq!(data, b"hello");
    }

    #[test]
    fn lookup_getattr_and_missing_names() {
        let mut s = server();
        call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "f"),
            ),
        );
        let (err, entry) = lookup(&mut s, FUSE_ROOT, "f");
        assert_eq!(err, 0);
        let file = entry_nodeid(&entry);

        let (err, attr_out) = call(&mut s, request(op::GETATTR, file, ROOT_CALLER, &[]));
        assert_eq!(err, 0);
        assert_eq!(attr_mode(&attr_out), S_IFREG | 0o644);

        let (err, _) = lookup(&mut s, FUSE_ROOT, "missing");
        assert_eq!(err, -errno::ENOENT);
    }

    #[test]
    fn mkdir_then_readdir_lists_dot_entries_and_children() {
        let mut s = server();
        call(
            &mut s,
            request(op::MKDIR, FUSE_ROOT, ROOT_CALLER, &mkdir_body(0o755, "dir")),
        );
        call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "file"),
            ),
        );

        let mut readdir = alloc::vec![0u8; 40];
        put_u64(&mut readdir, 8, 0);
        put_u32(&mut readdir, 16, 4096);
        let (err, out) = call(
            &mut s,
            request(op::READDIR, FUSE_ROOT, ROOT_CALLER, &readdir),
        );
        assert_eq!(err, 0);

        let mut names = Vec::new();
        let mut at = 0;
        while at < out.len() {
            let namelen = get_u32(&out, at + 16) as usize;
            names.push(String::from_utf8(out[at + 24..at + 24 + namelen].to_vec()).unwrap());
            at += (24 + namelen).next_multiple_of(8);
        }
        names.sort();
        assert_eq!(names, [".", "..", "dir", "file"]);
    }

    fn mkdir_body(mode: u32, name: &str) -> Vec<u8> {
        let mut body = alloc::vec![0u8; 8];
        put_u32(&mut body, 0, mode);
        body.extend_from_slice(&cname(name));
        body
    }

    #[test]
    fn permission_failures_come_back_as_errno() {
        let mut s = server();
        // Root's directory is 0777 in this fixture, so tighten it before a user tries.
        s.vol.set_credentials(Credentials::root());
        s.vol
            .set_mode(tpt_filesystem_core::inode::ROOT_INODE, 0o755, 0)
            .unwrap();
        let (err, _) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                USER,
                &create_body(0o100644, 0, "nope"),
            ),
        );
        assert_eq!(err, -errno::EACCES);
    }

    #[test]
    fn rename_unlink_and_type_errors() {
        let mut s = server();
        call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "a.txt"),
            ),
        );
        let mut rename = alloc::vec![0u8; 8];
        put_u64(&mut rename, 0, FUSE_ROOT);
        rename.extend_from_slice(&cname("a.txt"));
        rename.extend_from_slice(&cname("b.txt"));
        let (err, _) = call(&mut s, request(op::RENAME, FUSE_ROOT, ROOT_CALLER, &rename));
        assert_eq!(err, 0);
        assert_eq!(lookup(&mut s, FUSE_ROOT, "a.txt").0, -errno::ENOENT);
        assert_eq!(lookup(&mut s, FUSE_ROOT, "b.txt").0, 0);

        call(
            &mut s,
            request(op::MKDIR, FUSE_ROOT, ROOT_CALLER, &mkdir_body(0o755, "d")),
        );
        let (err, _) = call(
            &mut s,
            request(op::UNLINK, FUSE_ROOT, ROOT_CALLER, &cname("d")),
        );
        assert_eq!(err, -errno::EISDIR);
    }

    #[test]
    fn symlink_and_readlink() {
        let mut s = server();
        let mut body = cname("link");
        body.extend_from_slice(&cname("b.txt"));
        let (err, entry) = call(&mut s, request(op::SYMLINK, FUSE_ROOT, ROOT_CALLER, &body));
        assert_eq!(err, 0);
        let link = entry_nodeid(&entry);

        let (err, target) = call(&mut s, request(op::READLINK, link, ROOT_CALLER, &[]));
        assert_eq!(err, 0);
        assert_eq!(target, b"b.txt");
    }

    #[test]
    fn xattr_size_probe_then_fetch_then_too_small() {
        let mut s = server();
        let (_, entry) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "x"),
            ),
        );
        let file = entry_nodeid(&entry);

        let mut set = alloc::vec![0u8; 8];
        put_u32(&mut set, 0, 3);
        set.extend_from_slice(&cname("user.k"));
        set.extend_from_slice(b"abc");
        assert_eq!(
            call(&mut s, request(op::SETXATTR, file, ROOT_CALLER, &set)).0,
            0
        );

        let mut probe = alloc::vec![0u8; 8];
        probe.extend_from_slice(&cname("user.k"));
        let (err, size) = call(&mut s, request(op::GETXATTR, file, ROOT_CALLER, &probe));
        assert_eq!(err, 0);
        assert_eq!(get_u32(&size, 0), 3);
        assert_eq!(
            size.len(),
            8,
            "fuse_getxattr_out is 8 bytes; the kernel wants exactly that"
        );

        let mut fetch = alloc::vec![0u8; 8];
        put_u32(&mut fetch, 0, 3);
        fetch.extend_from_slice(&cname("user.k"));
        assert_eq!(
            call(&mut s, request(op::GETXATTR, file, ROOT_CALLER, &fetch)).1,
            b"abc"
        );

        let mut small = alloc::vec![0u8; 8];
        put_u32(&mut small, 0, 1);
        small.extend_from_slice(&cname("user.k"));
        assert_eq!(
            call(&mut s, request(op::GETXATTR, file, ROOT_CALLER, &small)).0,
            -errno::ERANGE
        );
    }

    #[test]
    fn setattr_sets_explicit_access_and_modification_times() {
        let mut s = server();
        let (_, entry) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "t"),
            ),
        );
        let file = entry_nodeid(&entry);

        let mut body = alloc::vec![0u8; 88];
        put_u32(&mut body, 0, setattr::ATIME | setattr::MTIME);
        // The request carries seconds and nanoseconds separately.
        put_u64(&mut body, 32, 1_500_000_000);
        put_u32(&mut body, 56, 0);
        put_u64(&mut body, 40, 2_000_000_000);
        put_u32(&mut body, 60, 123);
        let (err, out) = call(&mut s, request(op::SETATTR, file, ROOT_CALLER, &body));
        assert_eq!(err, 0);
        // attr_out: 16-byte header, then fuse_attr with atime at +24 and mtime at +32.
        assert_eq!(get_u64(&out, 16 + 24), 1_500_000_000);
        assert_eq!(get_u64(&out, 16 + 32), 2_000_000_000);
        assert_eq!(get_u32(&out, 16 + 52), 123, "nanoseconds of mtime survive");
    }

    #[test]
    fn setattr_changes_the_mode() {
        let mut s = server();
        let (_, entry) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "m"),
            ),
        );
        let file = entry_nodeid(&entry);

        let mut body = alloc::vec![0u8; 88];
        put_u32(&mut body, 0, setattr::MODE);
        put_u32(&mut body, 68, 0o600);
        let (err, out) = call(&mut s, request(op::SETATTR, file, ROOT_CALLER, &body));
        assert_eq!(err, 0);
        assert_eq!(attr_mode(&out), S_IFREG | 0o600);

        // A size change truncates the file.
        call(
            &mut s,
            request(op::WRITE, file, ROOT_CALLER, &write_body(0, b"0123456789")),
        );
        let mut resize = alloc::vec![0u8; 88];
        put_u32(&mut resize, 0, setattr::SIZE);
        put_u64(&mut resize, 16, 4);
        let (err, out) = call(&mut s, request(op::SETATTR, file, ROOT_CALLER, &resize));
        assert_eq!(err, 0);
        assert_eq!(
            get_u64(&out, 16 + 8),
            4,
            "the attributes report the new size"
        );

        let mut read = alloc::vec![0u8; 40];
        put_u32(&mut read, 16, 100);
        let (err, data) = call(&mut s, request(op::READ, file, ROOT_CALLER, &read));
        assert_eq!(err, 0);
        assert_eq!(data, b"0123");
    }

    /// Body for WRITE: the offset, then the data after the 40-byte header.
    fn write_body(offset: u64, data: &[u8]) -> Vec<u8> {
        let mut body = alloc::vec![0u8; 40];
        put_u64(&mut body, 8, offset);
        put_u32(&mut body, 16, data.len() as u32);
        body.extend_from_slice(data);
        body
    }

    #[test]
    fn statfs_reports_the_device() {
        let mut s = server();
        let (err, out) = call(&mut s, request(op::STATFS, FUSE_ROOT, ROOT_CALLER, &[]));
        assert_eq!(err, 0);
        assert!(
            get_u64(&out, 0) > get_u64(&out, 8),
            "some blocks are in use"
        );
        assert_eq!(get_u32(&out, 40), 1024);
    }

    #[test]
    fn a_file_unlinked_while_open_stays_readable_until_the_last_release() {
        let mut s = server();
        let (err, created) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "gone"),
            ),
        );
        assert_eq!(err, 0);
        let file = entry_nodeid(&created);
        let mut write = alloc::vec![0u8; 40];
        put_u64(&mut write, 8, 0);
        write.extend_from_slice(b"kept");
        assert_eq!(
            call(&mut s, request(op::WRITE, file, ROOT_CALLER, &write)).0,
            0
        );

        // Unlink while the create's handle is still open.
        assert_eq!(
            call(
                &mut s,
                request(op::UNLINK, FUSE_ROOT, ROOT_CALLER, &cname("gone"))
            )
            .0,
            0
        );
        let mut read = alloc::vec![0u8; 40];
        put_u64(&mut read, 8, 0);
        put_u32(&mut read, 16, 4);
        let (err, data) = call(&mut s, request(op::READ, file, ROOT_CALLER, &read));
        assert_eq!(err, 0, "still readable while open");
        assert_eq!(data, b"kept");
        assert_eq!(
            call(&mut s, request(op::GETATTR, file, ROOT_CALLER, &[0; 16])).0,
            0,
            "stored while open"
        );

        // The last release frees it.
        let release = alloc::vec![0u8; 24];
        assert_eq!(
            call(&mut s, request(op::RELEASE, file, ROOT_CALLER, &release)).0,
            0
        );
        assert_ne!(
            call(&mut s, request(op::GETATTR, file, ROOT_CALLER, &[0; 16])).0,
            0,
            "freed after the last release"
        );
    }

    #[test]
    fn flag_ioctls_transfer_the_smaller_of_the_command_width_and_the_buffer() {
        // lsattr and chattr encode FS_IOC_GETFLAGS as an 8-byte `long`, but pass a 4-byte
        // buffer. The reply must carry 4 bytes, and so must the set request.
        let mut s = server();
        let (err, entry) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "narrow"),
            ),
        );
        assert_eq!(err, 0);
        let file = entry_nodeid(&entry);
        const SET_8: u32 = 0x4008_6602;
        const GET_8: u32 = 0x8008_6601;

        let set = ioctl_body(SET_8, 0, &0x40u32.to_le_bytes());
        assert_eq!(
            call(&mut s, request(op::IOCTL, file, ROOT_CALLER, &set)).0,
            0
        );

        let get = ioctl_body(GET_8, 4, &[]);
        let (err, reply) = call(&mut s, request(op::IOCTL, file, ROOT_CALLER, &get));
        assert_eq!(err, 0);
        assert_eq!(
            &reply[16..],
            &0x40u32.to_le_bytes(),
            "four bytes, the flags"
        );
    }

    #[test]
    fn fsxattr_ioctls_map_linux_xflags_to_the_stored_flags() {
        // Newer lsattr and chattr use FS_IOC_FSGETXATTR and FS_IOC_FSSETXATTR (28-byte fsxattr).
        let mut s = server();
        let (err, entry) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "xattr-flags"),
            ),
        );
        assert_eq!(err, 0);
        let file = entry_nodeid(&entry);
        const GETX: u32 = 0x801C_581F;
        const SETX: u32 = 0x401C_5820;

        // Immutable (FS_XFLAG_IMMUTABLE, bit 3) in the fsxattr word.
        let mut word = alloc::vec![0u8; 28];
        word[..4].copy_from_slice(&0x8u32.to_le_bytes());
        let set = ioctl_body(SETX, 0, &word);
        assert_eq!(
            call(&mut s, request(op::IOCTL, file, ROOT_CALLER, &set)).0,
            0
        );

        // The stored flag is FLAG_IMMUTABLE (0x10), visible through the old ioctl as well.
        let get_flags = ioctl_body(0x8008_6601, 8, &[]);
        let (_, reply) = call(&mut s, request(op::IOCTL, file, ROOT_CALLER, &get_flags));
        assert_eq!(get_u32(&reply, 16), 0x10);

        let get = ioctl_body(GETX, 28, &[]);
        let (err, reply) = call(&mut s, request(op::IOCTL, file, ROOT_CALLER, &get));
        assert_eq!(err, 0);
        assert_eq!(reply.len(), 16 + 28, "the whole fsxattr comes back");
        assert_eq!(get_u32(&reply, 16), 0x8, "the immutable xflag");
    }

    #[test]
    fn lseek_finds_data_and_holes_and_refuses_past_the_end() {
        let mut s = server();
        let (err, created) = call(
            &mut s,
            request(
                op::CREATE,
                FUSE_ROOT,
                ROOT_CALLER,
                &create_body(0o100644, 0, "sparse"),
            ),
        );
        assert_eq!(err, 0);
        let file = entry_nodeid(&created);
        // One byte at offset 2048 leaves blocks 0 and 1 as a hole, and the file 2049 bytes long.
        let mut write = alloc::vec![0u8; 40];
        put_u64(&mut write, 8, 2048);
        write.push(b'x');
        assert_eq!(
            call(&mut s, request(op::WRITE, file, ROOT_CALLER, &write)).0,
            0
        );

        let seek = |s: &mut Server<MemDevice>, offset: u64, whence: u32| {
            let mut body = alloc::vec![0u8; 40];
            put_u64(&mut body, 8, offset);
            put_u32(&mut body, 16, whence);
            let (err, out) = call(s, request(op::LSEEK, file, ROOT_CALLER, &body));
            (err, if err == 0 { get_u64(&out, 0) } else { 0 })
        };
        assert_eq!(seek(&mut s, 0, 3), (0, 2048), "SEEK_DATA skips the hole");
        assert_eq!(
            seek(&mut s, 0, 4),
            (0, 0),
            "SEEK_HOLE at the start of the hole"
        );
        assert_eq!(
            seek(&mut s, 2048, 4),
            (0, 2049),
            "the end of the file is a hole"
        );
        assert_eq!(
            seek(&mut s, 2049, 3),
            (-errno::ENXIO, 0),
            "no data at the end"
        );
        assert_eq!(
            seek(&mut s, 0, 1),
            (-errno::EINVAL, 0),
            "SEEK_SET is the kernel's job"
        );
    }

    #[test]
    fn forget_gets_no_reply_and_unknown_ops_are_not_implemented() {
        let mut s = server();
        assert_eq!(s.handle(&request(op::FORGET, 2, 0, &[0; 8])), None);
        let (err, _) = call(&mut s, request(99, FUSE_ROOT, ROOT_CALLER, &[]));
        assert_eq!(err, -errno::ENOSYS);
    }
}
