// SPDX-License-Identifier: MIT OR Apache-2.0
//! Send and receive: moves a subvolume, or the changes from one snapshot to another, as a
//! byte stream.
//!
//! The stream is path based. Inode numbers are not carried, and a hard link is sent as one
//! copy of its data per name. A send lists the subvolume as a manifest of paths and their
//! attributes. A receive rebuilds that manifest. The stream ends with the digest of the
//! manifest it describes, and the receiver compares its result with that digest before it
//! commits, so a damaged or truncated stream is refused.
//!
//! An incremental send names its base snapshot and the digest of that snapshot's manifest.
//! A receiver applies it only to a base with the same digest.
//!
//! Stream layout: the magic `TPTSEND1`, then records. A record is a tag byte, a `u32`
//! payload length, and the payload. Integers are little-endian. A string is a `u16` length
//! and UTF-8 bytes. A byte blob is a `u32` length and the bytes.
//!
//! Supported file types are regular files, directories and symbolic links. Devices, FIFOs
//! and sockets are refused.

use std::io::{Read, Write};

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use sha2::{Digest, Sha256};

use crate::block::BlockDevice;
use crate::error::{Error, Result};
use crate::inode::{FileType, ROOT_INODE};
use crate::volume::Volume;

const MAGIC: &[u8; 8] = b"TPTSEND1";
/// Bytes per data record. Also the read size when hashing a file.
const CHUNK: usize = 64 * 1024;
/// Largest payload accepted on receive. This bounds the memory one record can take.
const MAX_PAYLOAD: u32 = 1 << 20;

const REC_BEGIN: u8 = 1;
const REC_ENTRY: u8 = 2;
const REC_DATA: u8 = 3;
const REC_ATTRS: u8 = 4;
const REC_XATTR: u8 = 5;
const REC_REMOVE: u8 = 6;
const REC_END: u8 = 7;

/// A receive error, with the device when it is still available. The device is `None` only
/// when an I/O error took it during the step that failed.
pub type ReceiveError<D> = (Error, Option<D>);

/// One path in a manifest: its type, attributes, and content.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    kind: FileType,
    perms: u32,
    uid: u32,
    gid: u32,
    mtime: u64,
    size: u64,
    /// SHA-256 of the contents of a regular file. Zero for other types.
    digest: [u8; 32],
    /// Target of a symbolic link. Empty for other types.
    target: String,
    xattrs: BTreeMap<String, Vec<u8>>,
}

/// Every path in a subvolume, by path. The root directory is the empty path.
type Manifest = BTreeMap<String, Entry>;

/// A base snapshot: its name, the digest of its manifest, and the manifest.
struct Base {
    name: String,
    digest: [u8; 32],
    manifest: Manifest,
}

/// Sends subvolume `subvolume` to `out`. With `base`, sends only the changes since that
/// snapshot. Sending does not change the image, and returns the device for reuse.
pub fn send<D: BlockDevice, W: Write>(
    dev: D,
    subvolume: u64,
    base: Option<u64>,
    out: &mut W,
) -> Result<D> {
    let (dev, base) = match base {
        None => (dev, None),
        Some(id) => {
            let mut listing = Volume::open(dev)?;
            let name = listing
                .subvolumes()?
                .into_iter()
                .find(|s| s.id == id)
                .ok_or(Error::NotFound)?
                .name;
            let mut snapshot = Volume::open_subvolume(listing.into_device(), id)?;
            let manifest = manifest(&mut snapshot)?;
            let digest = manifest_digest(&manifest)?;
            let base = Base {
                name,
                digest,
                manifest,
            };
            (snapshot.into_device(), Some(base))
        }
    };

    let mut vol = Volume::open_subvolume(dev, subvolume)?;
    let current = manifest(&mut vol)?;
    write_stream(&mut vol, base.as_ref(), &current, out)?;
    Ok(vol.into_device())
}

/// Receives a stream from `input` into a new writable subvolume named `name`, and returns
/// the device. `now` is the time recorded for the changes.
///
/// On failure, a partial subvolume is deleted, and the device comes back with the error.
/// The device is `None` only when an I/O error took it. In that case the image may hold an
/// empty or partial subvolume named `name`, which `tpt-fs subvolume delete` removes.
pub fn receive<D: BlockDevice, R: Read>(
    dev: D,
    name: &str,
    input: &mut R,
    now: u64,
) -> core::result::Result<D, ReceiveError<D>> {
    let base = match read_header(input) {
        Ok(base) => base,
        Err(error) => return Err((error, Some(dev))),
    };
    let (dev, id) = match base {
        None => create_empty(dev, name, now)?,
        Some((base_name, digest)) => copy_verified_base(dev, &base_name, &digest, name)?,
    };

    let mut vol = Volume::open_subvolume(dev, id).map_err(|e| (e, None))?;
    let applied = apply_all(&mut vol, input, now).and_then(|()| vol.commit());
    match applied {
        Ok(()) => Ok(vol.into_device()),
        Err(error) => {
            let dev = vol.into_device();
            Err((error, delete_partial(dev, id, now)))
        }
    }
}

/// Runs `result` against `vol` and hands back the device with its outcome.
fn finish<D: BlockDevice, T>(
    vol: Volume<D>,
    result: Result<T>,
) -> core::result::Result<(D, T), ReceiveError<D>> {
    let dev = vol.into_device();
    match result {
        Ok(value) => Ok((dev, value)),
        Err(error) => Err((error, Some(dev))),
    }
}

/// Creates the empty target subvolume for a full stream.
fn create_empty<D: BlockDevice>(
    dev: D,
    name: &str,
    now: u64,
) -> core::result::Result<(D, u64), ReceiveError<D>> {
    let mut vol = Volume::open(dev).map_err(|e| (e, None))?;
    let result = vol
        .create_empty_subvolume(name, now)
        .and_then(|id| vol.commit().map(|()| id));
    finish(vol, result)
}

/// Makes a writable copy of the base snapshot named `base_name`, after checking that its
/// manifest has the digest the stream names.
fn copy_verified_base<D: BlockDevice>(
    dev: D,
    base_name: &str,
    digest: &[u8; 32],
    name: &str,
) -> core::result::Result<(D, u64), ReceiveError<D>> {
    let mut listing = Volume::open(dev).map_err(|e| (e, None))?;
    let found = listing
        .subvolumes()
        .map(|list| list.into_iter().find(|s| s.name == base_name));
    let (dev, found) = finish(listing, found)?;
    let base_id = match found {
        Some(info) => info.id,
        None => return Err((Error::NotFound, Some(dev))),
    };

    let mut snapshot = Volume::open_subvolume(dev, base_id).map_err(|e| (e, None))?;
    let actual = manifest(&mut snapshot).and_then(|m| manifest_digest(&m));
    let (dev, actual) = finish(snapshot, actual)?;
    if &actual != digest {
        return Err((Error::InvalidStream, Some(dev)));
    }

    match Volume::copy_subvolume_writable(dev, base_id, name) {
        Ok(copied) => Ok(copied),
        Err(error) => Err((error, None)),
    }
}

/// Deletes a partial subvolume after a failed receive. Returns the device if it could be
/// reopened. The subvolume is removed at the next commit.
fn delete_partial<D: BlockDevice>(dev: D, id: u64, _now: u64) -> Option<D> {
    let mut vol = Volume::open(dev).ok()?;
    if vol.delete_subvolume(id).is_ok() {
        let _ = vol.commit();
    }
    Some(vol.into_device())
}

/// Reads the magic and the begin record. Returns the base name and digest for an
/// incremental stream.
fn read_header<R: Read>(input: &mut R) -> Result<Option<(String, [u8; 32])>> {
    let mut magic = [0u8; 8];
    read_exact(input, &mut magic)?;
    if &magic != MAGIC {
        return Err(Error::InvalidStream);
    }
    let (tag, payload) = read_record(input)?;
    if tag != REC_BEGIN {
        return Err(Error::InvalidStream);
    }
    let mut cur = Cursor::new(&payload);
    let base = match cur.u8()? {
        0 => None,
        1 => {
            let name = cur.string()?;
            let digest = cur.digest()?;
            Some((name, digest))
        }
        _ => return Err(Error::InvalidStream),
    };
    cur.finish()?;
    Ok(base)
}

/// Applies every record up to and including the end record, then checks the digest.
fn apply_all<D: BlockDevice, R: Read>(vol: &mut Volume<D>, input: &mut R, now: u64) -> Result<()> {
    loop {
        let (tag, payload) = read_record(input)?;
        let mut cur = Cursor::new(&payload);
        match tag {
            REC_END => {
                let expected = cur.digest()?;
                cur.finish()?;
                let actual = manifest_digest(&manifest(vol)?)?;
                return if actual == expected {
                    Ok(())
                } else {
                    Err(Error::InvalidStream)
                };
            }
            REC_ENTRY => apply_entry(vol, &mut cur, now)?,
            REC_DATA => apply_data(vol, &mut cur, now)?,
            REC_ATTRS => apply_attrs(vol, &mut cur, now)?,
            REC_XATTR => apply_xattr(vol, &mut cur, now)?,
            REC_REMOVE => apply_remove(vol, &mut cur, now)?,
            _ => return Err(Error::InvalidStream),
        }
        cur.finish()?;
    }
}

fn apply_entry<D: BlockDevice>(vol: &mut Volume<D>, cur: &mut Cursor, now: u64) -> Result<()> {
    let path = cur.string()?;
    let kind = file_kind(cur.u8()?)?;
    let target = cur.string()?;
    if path.is_empty() {
        return Err(Error::InvalidStream);
    }
    let (parent_path, name) = split(&path);
    let (parent, parent_kind) = resolve(vol, parent_path)?.ok_or(Error::InvalidStream)?;
    if parent_kind != FileType::Directory {
        return Err(Error::InvalidStream);
    }

    match resolve(vol, &path)? {
        None => match kind {
            FileType::Regular => {
                vol.create(parent, name, FileType::Regular, 0o600, now)?;
            }
            FileType::Directory => {
                vol.create(parent, name, FileType::Directory, 0o700, now)?;
            }
            _ => {
                vol.symlink(parent, name, &target, now)?;
            }
        },
        // The sender lists a type change as a removal first, so the names match here.
        Some((ino, found)) => match (kind, found) {
            (FileType::Regular, FileType::Regular) => vol.truncate(ino, 0, now)?,
            (FileType::Directory, FileType::Directory) => {}
            (FileType::Symlink, FileType::Symlink) => {
                vol.unlink(parent, name, now)?;
                vol.symlink(parent, name, &target, now)?;
            }
            _ => return Err(Error::InvalidStream),
        },
    }
    Ok(())
}

fn apply_data<D: BlockDevice>(vol: &mut Volume<D>, cur: &mut Cursor, now: u64) -> Result<()> {
    let path = cur.string()?;
    let offset = cur.u64()?;
    let bytes = cur.bytes()?;
    // The data must lie within the image. A sparse file can be larger than its device, but
    // receive verifies the whole file by reading it, so an offset of petabytes would keep the
    // receive busy for hours. The bound keeps that work proportional to the image.
    let capacity = vol.total_blocks().saturating_mul(vol.block_size() as u64);
    let end = offset
        .checked_add(bytes.len() as u64)
        .ok_or(Error::InvalidStream)?;
    if end > capacity {
        return Err(Error::InvalidStream);
    }
    let (ino, _) = resolve(vol, &path)?.ok_or(Error::InvalidStream)?;
    if vol.write(ino, offset, &bytes, now)? != bytes.len() {
        return Err(Error::Io);
    }
    Ok(())
}

fn apply_attrs<D: BlockDevice>(vol: &mut Volume<D>, cur: &mut Cursor, now: u64) -> Result<()> {
    let path = cur.string()?;
    let perms = cur.u32()?;
    let uid = cur.u32()?;
    let gid = cur.u32()?;
    let mtime = cur.u64()?;
    let (ino, _) = resolve(vol, &path)?.ok_or(Error::InvalidStream)?;
    // The attributes record replaces the whole xattr set; the xattr records follow it.
    for name in vol.listxattr(ino)? {
        vol.removexattr(ino, &name, now)?;
    }
    vol.chown(ino, uid, gid, now)?;
    vol.set_mode(ino, perms, now)?;
    vol.set_times(ino, Some(mtime), Some(mtime), now)
}

fn apply_xattr<D: BlockDevice>(vol: &mut Volume<D>, cur: &mut Cursor, now: u64) -> Result<()> {
    let path = cur.string()?;
    let name = cur.string()?;
    let value = cur.bytes()?;
    let (ino, _) = resolve(vol, &path)?.ok_or(Error::InvalidStream)?;
    vol.setxattr(ino, &name, &value, now)
}

fn apply_remove<D: BlockDevice>(vol: &mut Volume<D>, cur: &mut Cursor, now: u64) -> Result<()> {
    let path = cur.string()?;
    let kind = file_kind(cur.u8()?)?;
    if path.is_empty() {
        return Err(Error::InvalidStream);
    }
    let (_, found) = resolve(vol, &path)?.ok_or(Error::InvalidStream)?;
    if found != kind {
        return Err(Error::InvalidStream);
    }
    let (parent_path, name) = split(&path);
    let (parent, _) = resolve(vol, parent_path)?.ok_or(Error::InvalidStream)?;
    if kind == FileType::Directory {
        vol.rmdir(parent, name, now)
    } else {
        vol.unlink(parent, name, now)
    }
}

/// Lists every path in the subvolume, root first.
fn manifest<D: BlockDevice>(vol: &mut Volume<D>) -> Result<Manifest> {
    let mut out = Manifest::new();
    let mut pending = alloc::vec![(String::new(), ROOT_INODE)];
    while let Some((path, ino)) = pending.pop() {
        let entry = describe(vol, ino)?;
        if entry.kind == FileType::Directory {
            for child in vol.readdir(ino)? {
                let child_path = if path.is_empty() {
                    child.name
                } else {
                    format!("{path}/{}", child.name)
                };
                pending.push((child_path, child.inode));
            }
        }
        out.insert(path, entry);
    }
    Ok(out)
}

fn describe<D: BlockDevice>(vol: &mut Volume<D>, ino: u64) -> Result<Entry> {
    let node = vol.getattr(ino)?.ok_or(Error::NotFound)?;
    let kind = FileType::from_mode(node.mode).ok_or(Error::Unsupported)?;
    let mut entry = Entry {
        kind,
        perms: node.mode & 0o7777,
        uid: node.uid,
        gid: node.gid,
        mtime: node.mtime,
        size: node.size,
        digest: [0; 32],
        target: String::new(),
        xattrs: BTreeMap::new(),
    };
    match kind {
        FileType::Regular => entry.digest = digest_file(vol, ino, node.size)?,
        FileType::Directory => {}
        FileType::Symlink => entry.target = vol.readlink(ino)?,
        _ => return Err(Error::Unsupported),
    }
    for name in vol.listxattr(ino)? {
        let value = vol.getxattr(ino, &name)?;
        entry.xattrs.insert(name, value);
    }
    Ok(entry)
}

/// Granularity of the file digest and of data records. The chunks are fixed in bytes, not in
/// blocks, so two images with different block sizes agree on a file.
const SPARSE_CHUNK: u64 = 4096;
/// How many chunks one read covers.
const READ_CHUNKS: u64 = 16;

/// Calls `visit` for each chunk of the file that carries its contents, in ascending order: every
/// non-zero chunk, and the chunk holding the last byte even when it is zero, so the receiver
/// learns the size. A hole, or a zero chunk, is not visited. The walk follows the file's data
/// runs, so its work grows with the data, not with the logical size.
fn for_each_chunk<D: BlockDevice>(
    vol: &mut Volume<D>,
    ino: u64,
    size: u64,
    mut visit: impl FnMut(u64, &[u8]) -> Result<()>,
) -> Result<()> {
    if size == 0 {
        return Ok(());
    }
    let last = (size - 1) / SPARSE_CHUNK;
    // The first chunk index not yet visited.
    let mut next = 0u64;
    let mut pos = 0u64;
    while pos < size {
        let Some(data) = vol.seek_data(ino, pos)? else {
            break;
        };
        if data >= size {
            break;
        }
        let hole = vol.seek_hole(ino, data)?.unwrap_or(size).min(size);
        // Always move forward, even if the file reports a hole at its first data byte.
        pos = hole.max(data + 1);
        let end = hole.div_ceil(SPARSE_CHUNK);
        let mut index = (data / SPARSE_CHUNK).max(next);
        while index < end {
            let count = READ_CHUNKS.min(end - index);
            let start = index * SPARSE_CHUNK;
            let len = (count * SPARSE_CHUNK).min(size - start);
            let bytes = vol.read(ino, start, len as usize)?;
            if bytes.is_empty() {
                return Err(Error::CorruptNode);
            }
            for (i, chunk) in bytes.chunks(SPARSE_CHUNK as usize).enumerate() {
                let c = index + i as u64;
                if c == last || chunk.iter().any(|&b| b != 0) {
                    visit(c * SPARSE_CHUNK, chunk)?;
                }
                next = c + 1;
            }
            index += count;
        }
    }
    if next <= last {
        // The last chunk lies past every data run.
        let start = last * SPARSE_CHUNK;
        let bytes = vol.read(ino, start, (size - start) as usize)?;
        if bytes.is_empty() {
            return Err(Error::CorruptNode);
        }
        visit(start, &bytes)?;
    }
    Ok(())
}

/// Digest of a regular file's contents: its size, then each visited chunk with its offset and
/// length. Holes and zero chunks are not hashed, so a sparse file and a dense one with the same
/// non-zero contents have the same digest.
fn digest_file<D: BlockDevice>(vol: &mut Volume<D>, ino: u64, size: u64) -> Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(size.to_le_bytes());
    for_each_chunk(vol, ino, size, |offset, bytes| {
        hasher.update(offset.to_le_bytes());
        hasher.update((bytes.len() as u32).to_le_bytes());
        hasher.update(bytes);
        Ok(())
    })?;
    Ok(hasher.finalize().into())
}

/// Digest of a manifest, over a fixed encoding of every entry in path order.
fn manifest_digest(manifest: &Manifest) -> Result<[u8; 32]> {
    let mut buf = Vec::new();
    for (path, e) in manifest {
        put_str(&mut buf, path)?;
        put_u8(&mut buf, e.kind as u8);
        put_u32(&mut buf, e.perms);
        put_u32(&mut buf, e.uid);
        put_u32(&mut buf, e.gid);
        put_u64(&mut buf, e.mtime);
        put_u64(&mut buf, e.size);
        buf.extend_from_slice(&e.digest);
        put_str(&mut buf, &e.target)?;
        put_u32(
            &mut buf,
            u32::try_from(e.xattrs.len()).map_err(|_| Error::InvalidArgument)?,
        );
        for (name, value) in &e.xattrs {
            put_str(&mut buf, name)?;
            put_bytes(&mut buf, value)?;
        }
    }
    Ok(Sha256::digest(&buf).into())
}

/// Finds the inode and type at `path`. The empty path is the root. Returns `None` when a
/// component is missing or not a directory.
fn resolve<D: BlockDevice>(vol: &mut Volume<D>, path: &str) -> Result<Option<(u64, FileType)>> {
    vol.resolve_path(path)
}

/// Splits `path` into its parent path and final name.
fn split(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => ("", path),
    }
}

fn file_kind(byte: u8) -> Result<FileType> {
    match FileType::from_u8(byte) {
        Ok(kind @ (FileType::Regular | FileType::Directory | FileType::Symlink)) => Ok(kind),
        _ => Err(Error::InvalidStream),
    }
}

fn write_stream<D: BlockDevice, W: Write>(
    vol: &mut Volume<D>,
    base: Option<&Base>,
    current: &Manifest,
    out: &mut W,
) -> Result<()> {
    out.write_all(MAGIC).map_err(|_| Error::Io)?;
    let mut begin = Vec::new();
    match base {
        None => put_u8(&mut begin, 0),
        Some(base) => {
            put_u8(&mut begin, 1);
            put_str(&mut begin, &base.name)?;
            begin.extend_from_slice(&base.digest);
        }
    }
    put_record(out, REC_BEGIN, &begin)?;

    let empty = Manifest::new();
    let before = base.map_or(&empty, |b| &b.manifest);

    // Removals come first, deepest paths first, so a directory is empty before it goes.
    // In descending order every "a/..." sorts before "a".
    for (path, old) in before.iter().rev() {
        let gone = current.get(path).is_none_or(|new| new.kind != old.kind);
        if gone {
            let mut payload = Vec::new();
            put_str(&mut payload, path)?;
            put_u8(&mut payload, old.kind as u8);
            put_record(out, REC_REMOVE, &payload)?;
        }
    }

    // Changes come parents first. A directory's attributes wait until its children exist,
    // because creating a child changes the directory's modification time.
    let mut dirs = Vec::new();
    for (path, new) in current {
        let old = before.get(path);
        if old == Some(new) {
            continue;
        }
        if new.kind == FileType::Directory {
            if !path.is_empty() && old.is_none_or(|o| o.kind != FileType::Directory) {
                put_entry(out, path, new)?;
            }
            dirs.push((path, new));
            continue;
        }
        let replace = old
            .is_none_or(|o| o.kind != new.kind || o.digest != new.digest || o.target != new.target);
        if replace {
            put_entry(out, path, new)?;
            if new.kind == FileType::Regular {
                send_data(vol, out, path, new.size)?;
            }
        }
        put_attrs(out, path, new)?;
    }
    for (path, new) in dirs.into_iter().rev() {
        put_attrs(out, path, new)?;
    }

    put_record(out, REC_END, &manifest_digest(current)?)
}

/// Sends the contents of the regular file at `path` as data records. Only the chunks
/// `for_each_chunk` visits are sent; the receiver leaves the rest as holes. Contiguous chunks
/// share a record, up to `CHUNK` bytes.
fn send_data<D: BlockDevice, W: Write>(
    vol: &mut Volume<D>,
    out: &mut W,
    path: &str,
    size: u64,
) -> Result<()> {
    let (ino, _) = resolve(vol, path)?.ok_or(Error::NotFound)?;
    let mut run_start = 0u64;
    let mut run: Vec<u8> = Vec::new();
    for_each_chunk(vol, ino, size, |offset, bytes| {
        let contiguous = offset == run_start + run.len() as u64;
        if !run.is_empty() && (!contiguous || run.len() + bytes.len() > CHUNK) {
            put_data_record(out, path, run_start, &run)?;
            run.clear();
        }
        if run.is_empty() {
            run_start = offset;
        }
        run.extend_from_slice(bytes);
        Ok(())
    })?;
    if !run.is_empty() {
        put_data_record(out, path, run_start, &run)?;
    }
    Ok(())
}

fn put_data_record<W: Write>(out: &mut W, path: &str, offset: u64, bytes: &[u8]) -> Result<()> {
    let mut payload = Vec::new();
    put_str(&mut payload, path)?;
    put_u64(&mut payload, offset);
    put_bytes(&mut payload, bytes)?;
    put_record(out, REC_DATA, &payload)
}

fn put_entry<W: Write>(out: &mut W, path: &str, entry: &Entry) -> Result<()> {
    let mut payload = Vec::new();
    put_str(&mut payload, path)?;
    put_u8(&mut payload, entry.kind as u8);
    put_str(&mut payload, &entry.target)?;
    put_record(out, REC_ENTRY, &payload)
}

/// Sends the attributes of `path`, then each of its extended attributes.
fn put_attrs<W: Write>(out: &mut W, path: &str, entry: &Entry) -> Result<()> {
    let mut payload = Vec::new();
    put_str(&mut payload, path)?;
    put_u32(&mut payload, entry.perms);
    put_u32(&mut payload, entry.uid);
    put_u32(&mut payload, entry.gid);
    put_u64(&mut payload, entry.mtime);
    put_record(out, REC_ATTRS, &payload)?;
    for (name, value) in &entry.xattrs {
        let mut payload = Vec::new();
        put_str(&mut payload, path)?;
        put_str(&mut payload, name)?;
        put_bytes(&mut payload, value)?;
        put_record(out, REC_XATTR, &payload)?;
    }
    Ok(())
}

fn put_u8(buf: &mut Vec<u8>, value: u8) {
    buf.push(value);
}

fn put_u32(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(buf: &mut Vec<u8>, value: u64) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn put_str(buf: &mut Vec<u8>, value: &str) -> Result<()> {
    let len = u16::try_from(value.len()).map_err(|_| Error::InvalidArgument)?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(value.as_bytes());
    Ok(())
}

fn put_bytes(buf: &mut Vec<u8>, value: &[u8]) -> Result<()> {
    let len = u32::try_from(value.len()).map_err(|_| Error::InvalidArgument)?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(value);
    Ok(())
}

fn put_record<W: Write>(out: &mut W, tag: u8, payload: &[u8]) -> Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| Error::InvalidArgument)?;
    let mut head = [0u8; 5];
    head[0] = tag;
    head[1..].copy_from_slice(&len.to_le_bytes());
    out.write_all(&head)
        .and_then(|()| out.write_all(payload))
        .map_err(|_| Error::Io)
}

fn read_exact<R: Read>(input: &mut R, buf: &mut [u8]) -> Result<()> {
    input.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            Error::InvalidStream
        } else {
            Error::Io
        }
    })
}

fn read_record<R: Read>(input: &mut R) -> Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    read_exact(input, &mut head)?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]);
    if len > MAX_PAYLOAD {
        return Err(Error::InvalidStream);
    }
    let mut payload = alloc::vec![0u8; len as usize];
    read_exact(input, &mut payload)?;
    Ok((head[0], payload))
}

/// Reads fields from a record payload. Every read checks the length first.
struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn new(rest: &'a [u8]) -> Self {
        Self { rest }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.rest.len() < n {
            return Err(Error::InvalidStream);
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32> {
        let mut bytes = [0u8; 4];
        bytes.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(bytes))
    }

    fn u64(&mut self) -> Result<u64> {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(bytes))
    }

    fn string(&mut self) -> Result<String> {
        let mut len = [0u8; 2];
        len.copy_from_slice(self.take(2)?);
        let text = core::str::from_utf8(self.take(u16::from_le_bytes(len) as usize)?)
            .map_err(|_| Error::InvalidStream)?;
        Ok(String::from(text))
    }

    fn bytes(&mut self) -> Result<Vec<u8>> {
        let len = self.u32()? as usize;
        Ok(self.take(len)?.to_vec())
    }

    fn digest(&mut self) -> Result<[u8; 32]> {
        let mut out = [0u8; 32];
        out.copy_from_slice(self.take(32)?);
        Ok(out)
    }

    fn finish(&self) -> Result<()> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(Error::InvalidStream)
        }
    }
}
