// SPDX-License-Identifier: MIT OR Apache-2.0
//! A mounted subvolume: the file and directory operations users call (SPEC.md section 9).
//!
//! Operations change the in-memory trees. Nothing is durable until [`Volume::sync`]
//! (crash-safe via the intent log) or [`Volume::commit`] (checkpoint) is called.
//! Timestamps are supplied by the caller in nanoseconds, so the core needs no clock.

use alloc::string::String;
use alloc::vec::Vec;

use crate::acl::{self, Entry};
use crate::block::BlockDevice;
use crate::btree::{self, Key, Tree, max_value_len};
use crate::directory::{self, DirEntry};
use crate::error::{Error, Result};
use crate::extent::{self, Extent};
use crate::inode::{
    self, FLAG_APPEND_ONLY, FLAG_IMMUTABLE, FileType, HEADER_LEN, Inode, KNOWN_FLAGS, ROOT_INODE,
    S_IFDIR, S_IFLNK, S_IFMT, S_ISGID, S_ISUID, S_ISVTX, S_IXGRP,
};
use crate::permissions::{self, Credentials};
use crate::quota::{self, Owner, Quota};
use crate::refined::{FileBlock, PhysBlock, RunLength};
use crate::store::{BlockStore, tree_id};
use crate::subvolume::{self, SubvolumeInfo};
use crate::xattr;

/// Subvolume used by the single-subvolume API.
pub const DEFAULT_SUBVOLUME: u64 = 1;

/// Mode permission bits are masked to this range.
const PERMISSION_MASK: u32 = 0o7777;

/// Linux's `PATH_MAX`: a symbolic link's target may be up to this many bytes, less the NUL.
const PATH_MAX: usize = 4096;

/// Free blocks a write keeps in reserve for its inode update (a few tree nodes).
const WRITE_RESERVE: u64 = 16;

/// Data checksum changes applied to the checksum tree together, during a write.
const CHECKSUM_BATCH: usize = 64;

/// Outcome of [`Volume::repair_from_snapshots`]. Each entry is `(inode, logical block)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepairReport {
    /// Blocks rewritten from a snapshot copy that verified.
    pub repaired: Vec<(u64, u64)>,
    /// Damaged blocks with no verifying copy in any snapshot.
    pub unrepairable: Vec<(u64, u64)>,
}

/// Blocks held by one subvolume, as counted by [`Volume::subvolume_usage`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubvolumeUsage {
    /// Tree nodes in the inode, directory, xattr, and extent trees.
    pub metadata_blocks: u64,
    /// Data blocks mapped by the extent tree.
    pub data_blocks: u64,
}

/// A subvolume of a mounted filesystem.
pub struct Volume<D: BlockDevice> {
    store: BlockStore<D>,
    subvolume: u64,
    cred: Credentials,
    /// Open references to files, from [`Volume::hold`], by inode number. Not stored on disk.
    held: alloc::collections::BTreeMap<u64, u64>,
    /// Files that lost their last name while held. They are released when the last hold drops.
    /// Not stored on disk; see [`Volume::hold`].
    orphans: alloc::collections::BTreeSet<u64>,
}

/// The quotas recorded for one subvolume, as [`Volume::quota_report`] lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubvolumeQuotas {
    /// Subvolume id.
    pub subvolume: u64,
    /// Subvolume name.
    pub name: String,
    /// The subvolume quota, if it has one.
    pub quota: Option<Quota>,
    /// Owner quotas, in kind and id order.
    pub owners: Vec<(Owner, Quota)>,
}

/// Outcome of [`Volume::defragment`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DefragReport {
    /// Regular files examined.
    pub files: u64,
    /// Files moved into one consecutive run.
    pub moved: u64,
    /// Runs in the examined files before defragmentation.
    pub runs_before: u64,
    /// Runs in the examined files afterwards. A file that could not be moved keeps its runs.
    pub runs_after: u64,
}

impl<D: BlockDevice> Volume<D> {
    /// Mounts the device and opens the default subvolume.
    pub fn open(dev: D) -> Result<Self> {
        Ok(Self {
            store: BlockStore::open(dev)?,
            subvolume: DEFAULT_SUBVOLUME,
            cred: Credentials::root(),
            held: Default::default(),
            orphans: Default::default(),
        })
    }

    /// Sets the credentials later operations are checked against, and that new files are
    /// owned by. The default is root, which bypasses permission bits.
    pub fn set_credentials(&mut self, cred: Credentials) {
        self.cred = cred;
    }

    /// Changes the permission bits of `ino`. Only its owner or root may do this.
    pub fn set_mode(&mut self, ino: u64, permissions: u32, now: u64) -> Result<()> {
        let mut node = self.existing(ino)?;
        Self::ensure_mutable(&node)?;
        let requested = permissions & PERMISSION_MASK;
        if self.cred.uid != 0 && self.cred.uid != node.uid {
            // Linux reports a chmod by a non-owner as EPERM, not EACCES. The one exception is
            // clearing set-user-ID and set-group-ID by a writer: Linux does this itself when a
            // non-owner writes to such a file, and the kernel then asks the driver to do it.
            let old = node.mode & PERMISSION_MASK;
            let privilege_bits = S_ISUID | S_ISGID;
            let only_clears_privileges = requested & !privilege_bits == old & !privilege_bits
                && requested & privilege_bits != old & privilege_bits;
            if !(only_clears_privileges && self.check(&node, permissions::WRITE).is_ok()) {
                return Err(Error::NotPermitted);
            }
        }
        node.mode = (node.mode & S_IFMT) | requested;
        // Linux clears set-group-ID when a caller who is not a member of the file's group
        // changes the mode, so the bit cannot be used to gain a group.
        if self.cred.uid != 0 && !self.cred.in_group(node.gid) {
            node.mode &= !S_ISGID;
        }
        node.ctime = now;
        if let Some(bytes) = xattr::get(&mut self.store, self.subvolume, ino, acl::ACCESS_XATTR)? {
            let mut entries = acl::decode(&bytes)?;
            acl::sync_from_mode(&mut entries, node.mode);
            xattr::set(
                &mut self.store,
                self.subvolume,
                ino,
                acl::ACCESS_XATTR,
                &acl::encode(&entries),
            )?;
        }
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Changes the owner and group of `ino`. Only root may do this.
    pub fn chown(&mut self, ino: u64, uid: u32, gid: u32, now: u64) -> Result<()> {
        let mut node = self.existing(ino)?;
        Self::ensure_mutable(&node)?;
        // A non-root owner may give the file to a group it belongs to, and nothing else.
        // Linux reports every other chown by a non-root caller as EPERM.
        if self.cred.uid != 0
            && !(self.cred.uid == node.uid && uid == node.uid && self.cred.in_group(gid))
        {
            return Err(Error::NotPermitted);
        }
        // The inode's blocks and the one inode move from the old owners to the new ones.
        let before = Self::owners_of(node.uid, node.gid);
        let after = Self::owners_of(uid, gid);
        let lost: Vec<Owner> = before
            .iter()
            .copied()
            .filter(|o| !after.contains(o))
            .collect();
        let gained: Vec<Owner> = after
            .iter()
            .copied()
            .filter(|o| !before.contains(o))
            .collect();
        self.owner_check(&gained, node.blocks, 1)?;
        self.owner_adjust(&lost, -(node.blocks as i64), -1)?;
        self.owner_adjust(&gained, node.blocks as i64, 1)?;
        node.uid = uid;
        node.gid = gid;
        // Linux clears set-user-ID on every chown of a non-directory, and set-group-ID when
        // the file is group-executable (otherwise it marks mandatory locking).
        if !node.is_dir() {
            node.mode &= !S_ISUID;
            if node.mode & S_IXGRP != 0 {
                node.mode &= !S_ISGID;
            }
        }
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Sets the attribute flags of `ino`: `FLAG_IMMUTABLE`, `FLAG_APPEND_ONLY` and
    /// `FLAG_NODUMP` (see the `inode` module). Setting or clearing immutable or append-only needs root, and so does
    /// changing an inode that is already immutable or append-only. The owner may change the
    /// no-dump flag. Unknown bits are refused.
    pub fn set_flags(&mut self, ino: u64, flags: u32, now: u64) -> Result<()> {
        if flags & !KNOWN_FLAGS != 0 {
            return Err(Error::InvalidArgument);
        }
        let mut node = self.existing(ino)?;
        if self.cred.uid != 0 {
            if self.cred.uid != node.uid {
                return Err(Error::NotPermitted);
            }
            let restricted = FLAG_IMMUTABLE | FLAG_APPEND_ONLY;
            if node.flags & restricted != 0 || (node.flags ^ flags) & restricted != 0 {
                return Err(Error::NotPermitted);
            }
        }
        node.flags = flags;
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Checks whether the caller may access `ino` as `want` (a mask of [`permissions::READ`],
    /// [`permissions::WRITE`] and [`permissions::EXECUTE`]). An empty mask only checks that the
    /// inode exists. This is `access(2)`, and the answer is the same as for each operation.
    pub fn access(&mut self, ino: u64, want: u32) -> Result<()> {
        let node = self.existing(ino)?;
        if want == 0 {
            return Ok(());
        }
        self.check(&node, want)
    }

    /// Sets the access and modification times to `now`, as `utimensat` does when asked for
    /// the current time. Unlike explicit times, any caller with write permission may do this,
    /// not only the owner (Linux returns `EACCES` without write permission, `EPERM` for
    /// explicit times by a non-owner).
    pub fn set_times_to_now(&mut self, ino: u64, atime: bool, mtime: bool, now: u64) -> Result<()> {
        let mut node = self.existing(ino)?;
        Self::ensure_mutable(&node)?;
        // The owner may always do this. Anyone else needs write permission.
        if self.cred.uid != 0 && self.cred.uid != node.uid {
            self.check(&node, permissions::WRITE)?;
        }
        if atime {
            node.atime = now;
        }
        if mtime {
            node.mtime = now;
        }
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Refuses to remove or replace `victim` in directory `dir` when `dir` has the sticky bit
    /// and the caller owns neither the directory nor the entry (Linux returns `EPERM`).
    fn check_sticky(&self, dir: &Inode, victim: &Inode) -> Result<()> {
        if dir.mode & S_ISVTX != 0
            && self.cred.uid != 0
            && self.cred.uid != dir.uid
            && self.cred.uid != victim.uid
        {
            return Err(Error::NotPermitted);
        }
        Ok(())
    }

    /// Sets the access and modification times of `ino`. `None` leaves a time unchanged.
    ///
    /// Only the owner or root may do this. POSIX also lets a writer set the times to the
    /// current time; this implementation refuses that, so it is stricter than POSIX.
    pub fn set_times(
        &mut self,
        ino: u64,
        atime: Option<u64>,
        mtime: Option<u64>,
        now: u64,
    ) -> Result<()> {
        let mut node = self.existing(ino)?;
        if self.cred.uid != 0 && self.cred.uid != node.uid {
            return Err(Error::NotPermitted);
        }
        Self::ensure_mutable(&node)?;
        if let Some(atime) = atime {
            node.atime = atime;
        }
        if let Some(mtime) = mtime {
            node.mtime = mtime;
        }
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Creates the subvolume's root directory and checkpoints.
    ///
    /// Returns [`Error::AlreadyExists`] if the root directory is already present.
    pub fn create_root(&mut self, now: u64) -> Result<()> {
        if inode::get(&mut self.store, self.subvolume, ROOT_INODE)?.is_some() {
            return Err(Error::AlreadyExists);
        }
        let root = Inode::new(ROOT_INODE, S_IFDIR | 0o755, now);
        inode::put(&mut self.store, self.subvolume, &root)?;
        self.store.commit()
    }

    /// Returns the inode `ino`, if it exists.
    pub fn getattr(&mut self, ino: u64) -> Result<Option<Inode>> {
        inode::get(&mut self.store, self.subvolume, ino)
    }

    /// Finds `name` in directory `parent`.
    pub fn lookup(&mut self, parent: u64, name: &str) -> Result<Option<DirEntry>> {
        // A name that cannot exist is reported before the directory is searched, as Linux does.
        if name.len() > directory::MAX_NAME_LEN {
            return Err(Error::NameTooLong);
        }
        let dir = self.require_dir(parent)?;
        self.check(&dir, permissions::EXECUTE)?;
        directory::lookup(&mut self.store, self.subvolume, parent, name)
    }

    /// Lists the entries of directory `dir`, in hash order.
    pub fn readdir(&mut self, dir: u64) -> Result<Vec<DirEntry>> {
        let node = self.require_dir(dir)?;
        self.check(&node, permissions::READ)?;
        directory::list(&mut self.store, self.subvolume, dir)
    }

    /// Creates a file or directory `name` in `parent` and returns its inode number.
    ///
    /// `permissions` is the permission bits (for example `0o644`). The type comes from `kind`.
    pub fn create(
        &mut self,
        parent: u64,
        name: &str,
        kind: FileType,
        permissions: u32,
        now: u64,
    ) -> Result<u64> {
        directory::validate_name(name)?;
        if kind.is_special() {
            // Special files are made with mknod, which takes a device number.
            return Err(Error::InvalidArgument);
        }
        let mut dir = self.require_dir(parent)?;
        self.check(&dir, permissions::WRITE | permissions::EXECUTE)?;
        if directory::lookup(&mut self.store, self.subvolume, parent, name)?.is_some() {
            return Err(Error::AlreadyExists);
        }

        let ino = self.allocate_inode()?;
        let mode = kind.mode_bits() | (permissions & PERMISSION_MASK);
        let mut node = Inode::new(ino, mode, now);
        node.uid = self.cred.uid;
        node.gid = self.cred.gid;
        let inherited = self.default_acl(parent)?;
        if let Some(entries) = &inherited {
            node.mode = (node.mode & S_IFMT) | acl::mode_bits(entries);
        }
        inode::put(&mut self.store, self.subvolume, &node)?;
        if let Some(entries) = &inherited {
            self.store_acl(ino, entries, kind == FileType::Directory)?;
        }
        directory::add(
            &mut self.store,
            self.subvolume,
            parent,
            DirEntry {
                inode: ino,
                file_type: kind,
                name: String::from(name),
            },
        )?;

        if kind == FileType::Directory {
            dir.nlink += 1;
        }
        dir.mtime = now;
        dir.ctime = now;
        inode::put(&mut self.store, self.subvolume, &dir)?;
        Ok(ino)
    }

    /// Removes the non-directory `name` from `parent`. When the last link goes away, the
    /// inode and its data blocks are freed.
    pub fn unlink(&mut self, parent: u64, name: &str, now: u64) -> Result<()> {
        let mut dir = self.require_dir(parent)?;
        self.check(&dir, permissions::WRITE | permissions::EXECUTE)?;
        let entry = self.find(parent, name)?;
        if entry.file_type == FileType::Directory {
            return Err(Error::IsADirectory);
        }
        let victim = self.existing(entry.inode)?;
        self.check_sticky(&dir, &victim)?;
        Self::ensure_unlinkable(&victim)?;
        directory::remove(&mut self.store, self.subvolume, parent, name)?;

        let mut target =
            inode::get(&mut self.store, self.subvolume, entry.inode)?.ok_or(Error::CorruptNode)?;
        target.nlink -= 1;
        target.ctime = now;
        if target.nlink == 0 {
            self.retire(&target)?;
        } else {
            inode::put(&mut self.store, self.subvolume, &target)?;
        }

        dir.mtime = now;
        dir.ctime = now;
        inode::put(&mut self.store, self.subvolume, &dir)?;
        Ok(())
    }

    /// Removes the empty directory `name` from `parent`.
    pub fn rmdir(&mut self, parent: u64, name: &str, now: u64) -> Result<()> {
        let mut dir = self.require_dir(parent)?;
        self.check(&dir, permissions::WRITE | permissions::EXECUTE)?;
        let entry = self.find(parent, name)?;
        if entry.file_type != FileType::Directory {
            return Err(Error::NotADirectory);
        }
        let victim = self.existing(entry.inode)?;
        self.check_sticky(&dir, &victim)?;
        Self::ensure_unlinkable(&victim)?;
        if !directory::list(&mut self.store, self.subvolume, entry.inode)?.is_empty() {
            return Err(Error::DirectoryNotEmpty);
        }
        directory::remove(&mut self.store, self.subvolume, parent, name)?;
        self.release_inode(entry.inode)?;

        dir.nlink -= 1;
        dir.mtime = now;
        dir.ctime = now;
        inode::put(&mut self.store, self.subvolume, &dir)
    }

    /// Writes `data` into file `ino` at byte `offset` and returns the number of bytes
    /// written.
    ///
    /// Each touched block is rewritten copy-on-write to a fresh block. A partially
    /// written block keeps its other bytes. The file grows to cover the write.
    pub fn write(&mut self, ino: u64, offset: u64, data: &[u8], now: u64) -> Result<usize> {
        let mut node = self.require_file(ino)?;
        self.check(&node, permissions::WRITE)?;
        // An append-only file takes data only at its end or past it.
        if node.flags & FLAG_APPEND_ONLY != 0 && offset < node.size {
            return Err(Error::NotPermitted);
        }
        offset
            .checked_add(data.len() as u64)
            .ok_or(Error::FileTooLarge)?;
        let bs = self.block_size();

        // Quotas cannot change during one write, so whether any applies is decided once. With
        // none, the per-block quota work is skipped. The owner is the inode's owner.
        let quotas = self.quotas_in_use()?;
        let owner = quotas.then_some((node.uid, node.gid));

        // The block after the previous file block is the placement hint, so that a run of
        // writes stays one extent. Within this call, each block's placement is the next hint.
        let first = offset / bs as u64;
        let mut hint = match first.checked_sub(1) {
            Some(prev) => {
                extent::lookup(&mut self.store, self.subvolume, ino, FileBlock::new(prev))?
                    .map(|mapped| PhysBlock::from_raw(mapped.physical.get() + 1))
            }
            None => None,
        };

        // A failure after some bytes were written ends the write early, and the bytes
        // written so far are reported, as POSIX write(2) does for a short write.
        let mut written = 0usize;
        while written < data.len() {
            let pos = offset + written as u64;
            let index = pos / bs as u64;
            let in_block = (pos % bs as u64) as usize;
            let n = (bs - in_block).min(data.len() - written);
            // Keep room for the inode update below, which may need new tree nodes. When room
            // runs low, checkpoint first to release superseded blocks, and stop short only if
            // that is not enough.
            // A checksum change copies about four tree nodes when it is applied, so the reserve
            // also covers the changes still pending.
            let reserve = WRITE_RESERVE + 4 * self.store.pending_checksum_count() as u64;
            if self.store.allocator().free_blocks() < reserve {
                self.store.commit()?;
                if written > 0 && self.store.allocator().free_blocks() < reserve {
                    break;
                }
            }
            // Pending checksum changes are applied in batches of CHECKSUM_BATCH, so one batch
            // never needs more tree nodes than the reserve covers.
            let flushed = if self.store.pending_checksum_count() >= CHECKSUM_BATCH {
                self.store.flush_checksums()
            } else {
                Ok(())
            };
            if let Err(error) = flushed {
                if written == 0 {
                    return Err(error);
                }
                break;
            }
            match self.write_block(
                ino,
                index,
                in_block,
                &data[written..written + n],
                hint,
                owner,
            ) {
                Ok((new_blocks, physical)) => {
                    node.blocks += new_blocks;
                    hint = Some(PhysBlock::from_raw(physical + 1));
                }
                Err(_) if written > 0 => break,
                Err(error) => return Err(error),
            }
            written += n;
        }

        if written > 0 {
            node.size = node.size.max(offset + written as u64);
            node.mtime = now;
            node.ctime = now;
            inode::put(&mut self.store, self.subvolume, &node)?;
        }
        Ok(written)
    }

    /// Writes `bytes` at `in_block` within logical block `index` of file `ino`, copy-on-write,
    /// and returns how many new blocks it mapped (0 or 1).
    ///
    /// `hint` is the physical block to prefer. `owner` is the file's (uid, gid) when a quota is
    /// in use, and `None` otherwise. Returns how many new blocks were mapped (0 or 1) and the
    /// physical block that now holds the data.
    fn write_block(
        &mut self,
        ino: u64,
        index: u64,
        in_block: usize,
        bytes: &[u8],
        hint: Option<PhysBlock>,
        owner: Option<(u32, u32)>,
    ) -> Result<(u64, u64)> {
        let bs = self.block_size();
        let n = bytes.len();
        let current = extent::lookup(&mut self.store, self.subvolume, ino, FileBlock::new(index))?;
        let mut block = match current {
            Some(mapped) if n < bs => self.store.read_data_block(mapped.physical)?,
            _ => alloc::vec![0u8; bs],
        };
        block[in_block..in_block + n].copy_from_slice(bytes);

        // Only a new block uses quota. Overwriting a mapped block does not.
        let charged = match (current, owner) {
            (None, Some(owner)) => Some(owner),
            _ => None,
        };
        if current.is_none() && owner.is_some() {
            self.quota_check(1, 0)?;
        }
        if let Some((uid, gid)) = charged {
            self.owner_check(&Self::owners_of(uid, gid), 1, 0)?;
        }
        // Allocation, write and mapping are retried as one unit. A checkpoint releases blocks
        // that are allocated but not mapped, so a retry must allocate again, not reuse the
        // block the failed attempt took.
        let (previous, physical) = self.retry_on_full(|vol| {
            let physical = vol.store.alloc_data_block_near(hint)?;
            vol.store.write_data_block(physical, &block)?;
            let previous = extent::set(
                &mut vol.store,
                vol.subvolume,
                ino,
                FileBlock::new(index),
                Extent::single(physical),
            )?;
            Ok((previous, physical))
        })?;
        match previous {
            Some(previous) => {
                self.retry_on_full(|vol| vol.store.free_data_block(previous.physical))?;
                Ok((0, physical.get()))
            }
            None => {
                if owner.is_some() {
                    self.quota_adjust(1, 0)?;
                }
                if let Some((uid, gid)) = charged {
                    self.owner_adjust(&Self::owners_of(uid, gid), 1, 0)?;
                }
                Ok((1, physical.get()))
            }
        }
    }

    /// Whether any quota applies to the mounted subvolume: its own, or an owner's.
    fn quotas_in_use(&mut self) -> Result<bool> {
        Ok(quota::get(&mut self.store, self.subvolume)?.is_some()
            || !quota::owner_quotas(&mut self.store, self.subvolume)?.is_empty())
    }

    /// Runs `op`, and if it reports no space, checkpoints once and runs it again. The checkpoint
    /// releases the blocks that copy-on-write superseded since the last one. `op` must fail
    /// before it changes the tree, which holds for the extent and allocation steps used here.
    fn retry_on_full<T>(&mut self, mut op: impl FnMut(&mut Self) -> Result<T>) -> Result<T> {
        match op(self) {
            Err(Error::NoSpace) => {
                self.store.commit()?;
                op(self)
            }
            result => result,
        }
    }

    /// Number of extent runs that map inode `ino`. One run means the file is consecutive on
    /// the device.
    pub fn extent_runs(&mut self, ino: u64) -> Result<u64> {
        Ok(extent::runs(&mut self.store, self.subvolume, ino)?.len() as u64)
    }

    /// Moves every regular file that is split into several runs into one consecutive run of
    /// free blocks, then checkpoints. A file whose size has no free run to fit in is left as
    /// it is.
    ///
    /// Each block is copied to its new place and remapped, so the file's contents, sizes,
    /// holes and attributes do not change. The old blocks are released at the checkpoint.
    /// Hard links count once. The method needs free space for each moved file at its
    /// destination, and it changes no inode.
    pub fn defragment(&mut self) -> Result<DefragReport> {
        let mut report = DefragReport::default();
        for ino in self.regular_files()? {
            report.files += 1;
            let runs = extent::runs(&mut self.store, self.subvolume, ino)?;
            report.runs_before += runs.len() as u64;
            if runs.len() <= 1 {
                report.runs_after += runs.len() as u64;
                continue;
            }

            let total: u64 = runs.iter().map(|(_, run)| run.length.get()).sum();
            let placed = self.retry_on_full(|vol| vol.store.alloc_data_run(total));
            let mut to = match placed {
                Ok(start) => start,
                Err(Error::NoSpace) => {
                    report.runs_after += runs.len() as u64;
                    continue;
                }
                Err(error) => return Err(error),
            };

            for (index, run) in runs {
                for offset in 0..run.length.get() {
                    let source = PhysBlock::from_raw(run.physical.get() + offset);
                    let bytes = self.store.read_data_block(source)?;
                    self.store.write_data_block(to, &bytes)?;
                    let previous = extent::set(
                        &mut self.store,
                        self.subvolume,
                        ino,
                        FileBlock::new(index + offset),
                        Extent::single(to),
                    )?;
                    if let Some(previous) = previous {
                        self.store.free_data_block(previous.physical)?;
                    }
                    to = PhysBlock::from_raw(to.get() + 1);
                }
            }
            report.moved += 1;
            report.runs_after += extent::runs(&mut self.store, self.subvolume, ino)?.len() as u64;
        }
        self.commit()?;
        Ok(report)
    }

    /// Every regular file in the subvolume, once each, in ascending inode order.
    fn regular_files(&mut self) -> Result<Vec<u64>> {
        let mut files = alloc::collections::BTreeSet::new();
        let mut pending = alloc::vec![ROOT_INODE];
        while let Some(dir) = pending.pop() {
            for entry in self.readdir(dir)? {
                match entry.file_type {
                    FileType::Regular => {
                        files.insert(entry.inode);
                    }
                    FileType::Directory => pending.push(entry.inode),
                    _ => {}
                }
            }
        }
        Ok(files.into_iter().collect())
    }

    /// Repairs damaged data blocks of this subvolume from its snapshots.
    ///
    /// Every mapped block is read through its checksum. A block that fails is replaced by a
    /// copy of the same file block from the first snapshot whose copy verifies. Snapshots
    /// copy their data (SPEC B30), so a copy shares no block with the damaged one. Blocks with
    /// no verifying copy are listed as unrepairable. Metadata is not repaired here. This
    /// needs a writable subvolume.
    pub fn repair_from_snapshots(&mut self) -> Result<RepairReport> {
        let mut report = RepairReport::default();

        // Every mapped block, as (inode, logical block, physical block). Collected first, so
        // the repairs below cannot change the list being walked.
        let tree = self.store.get_tree(tree_id::EXTENT, self.subvolume)?;
        let mut blocks = Vec::new();
        for (key, value) in btree::range(&mut self.store, &tree, 0, Key::MAX)? {
            let ino = (key >> 64) as u64;
            let start = key as u64;
            let run = Extent::decode(&value)?;
            for offset in 0..run.length.get() {
                blocks.push((
                    ino,
                    start + offset,
                    PhysBlock::from_raw(run.physical.get() + offset),
                ));
            }
        }
        for (ino, index, damaged) in blocks {
            if self.store.read_data_block(damaged).is_ok() {
                continue;
            }
            match self.snapshot_copy(ino, index)? {
                Some(bytes) => {
                    self.replace_block(ino, index, damaged, &bytes)?;
                    report.repaired.push((ino, index));
                }
                None => report.unrepairable.push((ino, index)),
            }
        }
        Ok(report)
    }

    /// The contents of file block `index` of `ino` from the first read-only snapshot whose
    /// copy verifies, or `None` when no snapshot has a good copy.
    fn snapshot_copy(&mut self, ino: u64, index: u64) -> Result<Option<Vec<u8>>> {
        let snapshots: Vec<u64> = subvolume::list(&mut self.store)?
            .into_iter()
            .filter(|s| s.read_only)
            .map(|s| s.id)
            .collect();
        for snap in snapshots {
            let Some(copy) = extent::lookup(&mut self.store, snap, ino, FileBlock::new(index))?
            else {
                continue;
            };
            if let Ok(bytes) = self.store.read_data_block(copy.physical) {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }

    /// Moves file block `index` of `ino` off its damaged physical block `damaged`, onto a new
    /// block that holds `bytes`. The change is committed with the next sync.
    fn replace_block(
        &mut self,
        ino: u64,
        index: u64,
        damaged: PhysBlock,
        bytes: &[u8],
    ) -> Result<()> {
        let physical = self.store.alloc_data_block()?;
        self.store.write_data_block(physical, bytes)?;
        extent::set(
            &mut self.store,
            self.subvolume,
            ino,
            FileBlock::new(index),
            Extent::single(physical),
        )?;
        self.store.free_data_block(damaged)
    }

    /// Finds the first byte at or after `offset` that is stored data (`lseek` with
    /// `SEEK_DATA`). Data is any block the file maps, so a hole is skipped.
    ///
    /// Returns `None` when there is no data at or after `offset`, which is `ENXIO` in
    /// `lseek`. Reads only the file's extent runs.
    pub fn seek_data(&mut self, ino: u64, offset: u64) -> Result<Option<u64>> {
        let node = self.require_file(ino)?;
        self.check(&node, permissions::READ)?;
        if offset >= node.size {
            return Ok(None);
        }
        let bs = self.block_size() as u64;
        let index = offset / bs;
        for (start, run) in extent::runs(&mut self.store, self.subvolume, ino)? {
            let end = start + run.length.get();
            if end <= index {
                continue;
            }
            let at = offset.max(start.max(index) * bs);
            return Ok((at < node.size).then_some(at));
        }
        Ok(None)
    }

    /// Finds the first hole at or after `offset` (`lseek` with `SEEK_HOLE`). The end of the
    /// file counts as a hole, so a file with no hole after `offset` returns its size.
    ///
    /// Returns `None` when `offset` is at or past the end of the file, which is `ENXIO` in
    /// `lseek`.
    pub fn seek_hole(&mut self, ino: u64, offset: u64) -> Result<Option<u64>> {
        let node = self.require_file(ino)?;
        self.check(&node, permissions::READ)?;
        if offset >= node.size {
            return Ok(None);
        }
        let bs = self.block_size() as u64;
        let mut block = offset / bs;
        for (start, run) in extent::runs(&mut self.store, self.subvolume, ino)? {
            let end = start + run.length.get();
            if end <= block {
                continue;
            }
            if start > block {
                break;
            }
            block = end;
        }
        Ok(Some(offset.max(block * bs).min(node.size)))
    }

    /// Sets the size of regular file `ino`. Only a writer may do this.
    ///
    /// Shrinking frees the blocks wholly past the new end, and zeroes the tail of the block
    /// the new end falls inside, so a later extension reads zeros there. Growing only changes
    /// the size: the new range is a hole, and holes read as zeros.
    pub fn truncate(&mut self, ino: u64, size: u64, now: u64) -> Result<()> {
        self.truncate_checked(ino, size, now, true)
    }

    /// Sets the size of file `ino` for a caller that already has it open for writing, as
    /// `ftruncate(2)` does. Linux checks permission when the file is opened, not on each
    /// truncate, so the mode bits are not checked again. The immutable and append-only rules
    /// still apply.
    pub fn truncate_open_file(&mut self, ino: u64, size: u64, now: u64) -> Result<()> {
        self.truncate_checked(ino, size, now, false)
    }

    fn truncate_checked(&mut self, ino: u64, size: u64, now: u64, check_mode: bool) -> Result<()> {
        let mut node = self.require_file(ino)?;
        if check_mode {
            self.check(&node, permissions::WRITE)?;
        } else {
            Self::ensure_mutable(&node)?;
        }
        if node.flags & FLAG_APPEND_ONLY != 0 {
            return Err(Error::NotPermitted);
        }
        let bs = self.block_size() as u64;
        if size < node.size {
            let first_dead = size.div_ceil(bs);
            let freed = extent::truncate_from(&mut self.store, self.subvolume, ino, first_dead)?;
            for block in &freed {
                self.store.free_data_block(*block)?;
            }
            node.blocks -= freed.len() as u64;
            self.quota_adjust(-(freed.len() as i64), 0)?;
            self.owner_adjust(
                &Self::owners_of(node.uid, node.gid),
                -(freed.len() as i64),
                0,
            )?;

            let in_block = (size % bs) as usize;
            if in_block != 0 {
                let index = size / bs;
                if let Some(current) =
                    extent::lookup(&mut self.store, self.subvolume, ino, FileBlock::new(index))?
                {
                    let mut block = self.store.read_data_block(current.physical)?;
                    block[in_block..].fill(0);
                    let physical = self.store.alloc_data_block()?;
                    self.store.write_data_block(physical, &block)?;
                    extent::set(
                        &mut self.store,
                        self.subvolume,
                        ino,
                        FileBlock::new(index),
                        Extent::single(physical),
                    )?;
                    self.store.free_data_block(current.physical)?;
                }
            }
        }
        node.size = size;
        node.mtime = now;
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Reads up to `len` bytes from file `ino` starting at `offset`.
    ///
    /// Returns fewer bytes at end of file. Holes read as zeros.
    ///
    /// A block whose checksum fails is repaired from a read-only snapshot when this subvolume
    /// is writable and a snapshot holds a verifying copy: the block is rewritten and the read
    /// returns the good data. Otherwise the read fails with [`Error::ChecksumMismatch`]. The
    /// repair is committed with the next sync.
    pub fn read(&mut self, ino: u64, offset: u64, len: usize) -> Result<Vec<u8>> {
        let node = self.require_file(ino)?;
        self.check(&node, permissions::READ)?;
        if offset >= node.size {
            return Ok(Vec::new());
        }
        let want = (node.size - offset).min(len as u64) as usize;
        let bs = self.block_size();

        let mut out = Vec::with_capacity(want);
        while out.len() < want {
            let pos = offset + out.len() as u64;
            let index = pos / bs as u64;
            let in_block = (pos % bs as u64) as usize;
            let n = (bs - in_block).min(want - out.len());
            match extent::lookup(&mut self.store, self.subvolume, ino, FileBlock::new(index))? {
                Some(current) => {
                    let block = match self.store.read_data_block(current.physical) {
                        Ok(block) => block,
                        Err(Error::ChecksumMismatch) if !self.store.is_read_only() => {
                            let Some(good) = self.snapshot_copy(ino, index)? else {
                                return Err(Error::ChecksumMismatch);
                            };
                            self.replace_block(ino, index, current.physical, &good)?;
                            good
                        }
                        Err(e) => return Err(e),
                    };
                    out.extend_from_slice(&block[in_block..in_block + n]);
                }
                None => out.resize(out.len() + n, 0),
            }
        }
        Ok(out)
    }

    /// Creates symbolic link `name` in `parent` that points at `target`, and returns its
    /// inode number.
    ///
    /// The target is stored inline with the inode. A target longer than the inline limit
    /// returns [`Error::ValueTooLarge`]. The limit is about 190 bytes at 1 KiB blocks.
    pub fn symlink(&mut self, parent: u64, name: &str, target: &str, now: u64) -> Result<u64> {
        directory::validate_name(name)?;
        // A target up to PATH_MAX - 1 bytes is accepted, as Linux does. A short one is kept in
        // the inode; a longer one is written as the link's data, in extents.
        if target.len() > PATH_MAX - 1 {
            return Err(Error::NameTooLong);
        }
        let mut dir = self.require_dir(parent)?;
        self.check(&dir, permissions::WRITE | permissions::EXECUTE)?;
        if directory::lookup(&mut self.store, self.subvolume, parent, name)?.is_some() {
            return Err(Error::AlreadyExists);
        }

        let ino = self.allocate_inode()?;
        let mut node = Inode::new(ino, S_IFLNK | 0o777, now);
        node.uid = self.cred.uid;
        node.gid = self.cred.gid;
        node.size = target.len() as u64;
        if target.len() <= self.max_inline() {
            node.inline_data = target.as_bytes().to_vec();
        }
        inode::put(&mut self.store, self.subvolume, &node)?;
        if target.len() > self.max_inline() {
            // The creator owns the link, and the link's mode grants the owner write, so this
            // write is always allowed. A failure leaves nothing behind.
            if let Err(e) = self.write(ino, 0, target.as_bytes(), now) {
                self.release_inode(ino)?;
                return Err(e);
            }
        }
        directory::add(
            &mut self.store,
            self.subvolume,
            parent,
            DirEntry {
                inode: ino,
                file_type: FileType::Symlink,
                name: String::from(name),
            },
        )?;

        dir.mtime = now;
        dir.ctime = now;
        inode::put(&mut self.store, self.subvolume, &dir)?;
        Ok(ino)
    }

    /// Returns the target of symbolic link `ino`.
    pub fn readlink(&mut self, ino: u64) -> Result<String> {
        let node = self.existing(ino)?;
        if node.mode & S_IFMT != S_IFLNK {
            return Err(Error::NotASymlink);
        }
        let bytes = if node.inline_data.is_empty() {
            // A target too long for the inode is stored as the link's data.
            self.read(ino, 0, node.size as usize)?
        } else {
            node.inline_data
        };
        String::from_utf8(bytes).map_err(|_| Error::CorruptNode)
    }

    /// Adds hard link `name` in `parent` to the existing non-directory inode `target`.
    pub fn link(&mut self, parent: u64, name: &str, target: u64, now: u64) -> Result<()> {
        directory::validate_name(name)?;
        let mut dir = self.require_dir(parent)?;
        self.check(&dir, permissions::WRITE | permissions::EXECUTE)?;
        let mut node = self.existing(target)?;
        if node.is_dir() {
            return Err(Error::IsADirectory);
        }
        // A file with no names left (kept open after its last unlink) cannot gain one.
        if node.nlink == 0 {
            return Err(Error::NotFound);
        }
        Self::ensure_mutable(&node)?;
        if directory::lookup(&mut self.store, self.subvolume, parent, name)?.is_some() {
            return Err(Error::AlreadyExists);
        }

        let file_type = FileType::from_mode(node.mode).ok_or(Error::CorruptNode)?;
        directory::add(
            &mut self.store,
            self.subvolume,
            parent,
            DirEntry {
                inode: target,
                file_type,
                name: String::from(name),
            },
        )?;

        node.nlink += 1;
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)?;
        dir.mtime = now;
        dir.ctime = now;
        inode::put(&mut self.store, self.subvolume, &dir)
    }

    /// Sets extended attribute `name` on `ino` to `value`. Only the owner or root may do this.
    ///
    /// See [`crate::xattr`] for the size limit.
    pub fn setxattr(&mut self, ino: u64, name: &str, value: &[u8], now: u64) -> Result<()> {
        let mut node = self.existing(ino)?;
        self.check_owner(&node)?;
        if acl::is_reserved(name) {
            // The ACL has its own validated path; see set_acl.
            return Err(Error::InvalidArgument);
        }
        xattr::set(&mut self.store, self.subvolume, ino, name, value)?;
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Returns extended attribute `name` of `ino`. Returns [`Error::NotFound`] if it is not
    /// set.
    pub fn getxattr(&mut self, ino: u64, name: &str) -> Result<Vec<u8>> {
        let node = self.existing(ino)?;
        self.check(&node, permissions::READ)?;
        xattr::get(&mut self.store, self.subvolume, ino, name)?.ok_or(Error::NotFound)
    }

    /// Lists the extended attribute names of `ino`, sorted.
    pub fn listxattr(&mut self, ino: u64) -> Result<Vec<String>> {
        let node = self.existing(ino)?;
        self.check(&node, permissions::READ)?;
        xattr::list(&mut self.store, self.subvolume, ino)
    }

    /// Removes extended attribute `name` from `ino`. Returns [`Error::NotFound`] if it is
    /// not set. Only the owner or root may do this.
    pub fn removexattr(&mut self, ino: u64, name: &str, now: u64) -> Result<()> {
        let mut node = self.existing(ino)?;
        self.check_owner(&node)?;
        if acl::is_reserved(name) {
            return Err(Error::InvalidArgument);
        }
        if !xattr::remove(&mut self.store, self.subvolume, ino, name)? {
            return Err(Error::NotFound);
        }
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Replaces the access ACL of `ino` with `entries`. Only the owner or root may do this.
    ///
    /// The entries are validated first ([`acl::validate`]). The mode bits are then set to
    /// match them, with the mask as the group class.
    pub fn set_acl(&mut self, ino: u64, entries: &[Entry], now: u64) -> Result<()> {
        let mut node = self.existing(ino)?;
        self.check_owner(&node)?;
        acl::validate(entries)?;
        xattr::set(
            &mut self.store,
            self.subvolume,
            ino,
            acl::ACCESS_XATTR,
            &acl::encode(entries),
        )?;
        node.mode = (node.mode & S_IFMT) | acl::mode_bits(entries);
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Returns the access ACL of `ino`, or `None` if it uses only mode bits.
    pub fn get_acl(&mut self, ino: u64) -> Result<Option<Vec<Entry>>> {
        let node = self.existing(ino)?;
        self.check(&node, permissions::READ)?;
        match xattr::get(&mut self.store, self.subvolume, ino, acl::ACCESS_XATTR)? {
            None => Ok(None),
            Some(bytes) => acl::decode(&bytes).map(Some),
        }
    }

    /// Replaces the default ACL of directory `dir`. New files and directories created in it
    /// inherit it. Only the owner or root may do this.
    pub fn set_default_acl(&mut self, dir: u64, entries: &[Entry], now: u64) -> Result<()> {
        let mut node = self.existing(dir)?;
        self.check_owner(&node)?;
        if !node.is_dir() {
            return Err(Error::NotADirectory);
        }
        acl::validate(entries)?;
        xattr::set(
            &mut self.store,
            self.subvolume,
            dir,
            acl::DEFAULT_XATTR,
            &acl::encode(entries),
        )?;
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Returns the default ACL of directory `dir`, or `None` if it has none.
    pub fn get_default_acl(&mut self, dir: u64) -> Result<Option<Vec<Entry>>> {
        let node = self.existing(dir)?;
        self.check(&node, permissions::READ)?;
        match xattr::get(&mut self.store, self.subvolume, dir, acl::DEFAULT_XATTR)? {
            None => Ok(None),
            Some(bytes) => acl::decode(&bytes).map(Some),
        }
    }

    /// Removes the default ACL of directory `dir`. Only the owner or root may do this.
    pub fn clear_default_acl(&mut self, dir: u64, now: u64) -> Result<()> {
        let mut node = self.existing(dir)?;
        self.check_owner(&node)?;
        xattr::remove(&mut self.store, self.subvolume, dir, acl::DEFAULT_XATTR)?;
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Removes the access ACL of `ino`. The mode bits stay as they are. Only the owner or
    /// root may do this.
    pub fn clear_acl(&mut self, ino: u64, now: u64) -> Result<()> {
        let mut node = self.existing(ino)?;
        self.check_owner(&node)?;
        xattr::remove(&mut self.store, self.subvolume, ino, acl::ACCESS_XATTR)?;
        node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &node)
    }

    /// Creates a special file `name` in `parent` and returns its inode number.
    ///
    /// `kind` is [`FileType::CharDevice`], [`FileType::BlockDevice`], [`FileType::Fifo`], or
    /// [`FileType::Socket`]. Device nodes keep `rdev` and require root, as on POSIX. FIFOs and
    /// sockets ignore `rdev`. Reading or writing a special file returns
    /// [`Error::InvalidArgument`]: device I/O is not part of the core.
    pub fn mknod(
        &mut self,
        parent: u64,
        name: &str,
        kind: FileType,
        permissions: u32,
        rdev: u64,
        now: u64,
    ) -> Result<u64> {
        directory::validate_name(name)?;
        if !kind.is_special() {
            return Err(Error::InvalidArgument);
        }
        let is_device = matches!(kind, FileType::CharDevice | FileType::BlockDevice);
        if is_device && self.cred.uid != 0 {
            return Err(Error::NotPermitted);
        }
        let mut dir = self.require_dir(parent)?;
        self.check(&dir, permissions::WRITE | permissions::EXECUTE)?;
        if directory::lookup(&mut self.store, self.subvolume, parent, name)?.is_some() {
            return Err(Error::AlreadyExists);
        }

        let ino = self.allocate_inode()?;
        let mode = kind.mode_bits() | (permissions & PERMISSION_MASK);
        let mut node = Inode::new(ino, mode, now);
        node.uid = self.cred.uid;
        node.gid = self.cred.gid;
        if is_device {
            node.inline_data = rdev.to_le_bytes().to_vec();
        }
        let inherited = self.default_acl(parent)?;
        if let Some(entries) = &inherited {
            node.mode = (node.mode & S_IFMT) | acl::mode_bits(entries);
        }
        inode::put(&mut self.store, self.subvolume, &node)?;
        if let Some(entries) = &inherited {
            self.store_acl(ino, entries, false)?;
        }
        directory::add(
            &mut self.store,
            self.subvolume,
            parent,
            DirEntry {
                inode: ino,
                file_type: kind,
                name: String::from(name),
            },
        )?;

        dir.mtime = now;
        dir.ctime = now;
        inode::put(&mut self.store, self.subvolume, &dir)?;
        Ok(ino)
    }

    /// Returns the device number of a character or block device node.
    ///
    /// Returns [`Error::InvalidArgument`] for any other kind of inode.
    pub fn device_number(&mut self, ino: u64) -> Result<u64> {
        let node = self.existing(ino)?;
        match FileType::from_mode(node.mode) {
            Some(FileType::CharDevice | FileType::BlockDevice) => {
                let bytes: [u8; 8] = node
                    .inline_data
                    .as_slice()
                    .try_into()
                    .map_err(|_| Error::CorruptNode)?;
                Ok(u64::from_le_bytes(bytes))
            }
            _ => Err(Error::InvalidArgument),
        }
    }

    /// Renames `src_name` in `src_dir` to `dst_name` in `dst_dir`.
    ///
    /// Follows POSIX rules:
    /// - Renaming a name to itself, or to another hard link of the same file, does nothing.
    /// - An existing target is replaced. A file cannot replace a directory, a directory
    ///   cannot replace a file, and a directory can replace only an empty directory.
    /// - A directory cannot move into its own subtree ([`Error::InvalidArgument`]). Without
    ///   parent pointers, this walks the moved directory's subtree, so it costs in
    ///   proportion to that subtree.
    /// - Both directories need write and search permission.
    ///
    /// Every check runs before anything changes.
    pub fn rename(
        &mut self,
        src_dir: u64,
        src_name: &str,
        dst_dir: u64,
        dst_name: &str,
        now: u64,
    ) -> Result<()> {
        directory::validate_name(dst_name)?;
        let mut src_parent = self.require_dir(src_dir)?;
        self.check(&src_parent, permissions::WRITE | permissions::EXECUTE)?;
        let same_dir = src_dir == dst_dir;
        let mut dst_parent = if same_dir {
            src_parent.clone()
        } else {
            let node = self.require_dir(dst_dir)?;
            self.check(&node, permissions::WRITE | permissions::EXECUTE)?;
            node
        };

        let moved = self.find(src_dir, src_name)?;
        if same_dir && src_name == dst_name {
            return Ok(());
        }
        let mut moved_node = self.existing(moved.inode)?;
        let existing = directory::lookup(&mut self.store, self.subvolume, dst_dir, dst_name)?;
        if existing
            .as_ref()
            .is_some_and(|target| target.inode == moved.inode)
        {
            return Ok(());
        }
        if moved_node.is_dir() && self.is_within(moved.inode, dst_dir)? {
            return Err(Error::InvalidArgument);
        }
        Self::ensure_unlinkable(&moved_node)?;
        self.check_sticky(&src_parent, &moved_node)?;

        let replaced = match existing {
            None => None,
            Some(target) => {
                let node = self.existing(target.inode)?;
                self.check_sticky(&dst_parent, &node)?;
                Self::ensure_unlinkable(&node)?;
                match (moved_node.is_dir(), node.is_dir()) {
                    (true, false) => return Err(Error::NotADirectory),
                    (false, true) => return Err(Error::IsADirectory),
                    (true, true) => {
                        if !directory::list(&mut self.store, self.subvolume, target.inode)?
                            .is_empty()
                        {
                            return Err(Error::DirectoryNotEmpty);
                        }
                    }
                    (false, false) => {}
                }
                Some((target, node))
            }
        };

        if let Some((target, mut node)) = replaced {
            directory::remove(&mut self.store, self.subvolume, dst_dir, dst_name)?;
            if node.is_dir() {
                self.release_inode(target.inode)?;
                let parent = if same_dir {
                    &mut src_parent
                } else {
                    &mut dst_parent
                };
                parent.nlink -= 1;
            } else {
                node.nlink -= 1;
                node.ctime = now;
                if node.nlink == 0 {
                    self.retire(&node)?;
                } else {
                    inode::put(&mut self.store, self.subvolume, &node)?;
                }
            }
        }

        directory::remove(&mut self.store, self.subvolume, src_dir, src_name)?;
        directory::add(
            &mut self.store,
            self.subvolume,
            dst_dir,
            DirEntry {
                inode: moved.inode,
                file_type: moved.file_type,
                name: String::from(dst_name),
            },
        )?;

        if moved_node.is_dir() && !same_dir {
            src_parent.nlink -= 1;
            dst_parent.nlink += 1;
        }
        moved_node.ctime = now;
        inode::put(&mut self.store, self.subvolume, &moved_node)?;

        src_parent.mtime = now;
        src_parent.ctime = now;
        inode::put(&mut self.store, self.subvolume, &src_parent)?;
        if !same_dir {
            dst_parent.mtime = now;
            dst_parent.ctime = now;
            inode::put(&mut self.store, self.subvolume, &dst_parent)?;
        }
        Ok(())
    }

    /// Makes all changes crash-safe. Data blocks are flushed first, then the metadata
    /// that points at them is appended to the intent log.
    pub fn sync(&mut self) -> Result<()> {
        self.store.flush_device()?;
        self.store.sync()
    }

    /// Makes this volume refuse every write with [`Error::ReadOnly`], as a read-only mount
    /// needs. A read of a damaged block then fails with [`Error::ChecksumMismatch`] and is not
    /// repaired, so the image is not written.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.store.set_read_only(read_only);
    }

    /// Checkpoints all changes: writes the superblock and resets the intent log.
    pub fn commit(&mut self) -> Result<()> {
        self.store.commit()
    }

    /// Discards every change made since the last [`Volume::sync`] (or commit), and returns the
    /// volume as it was at that point. The same subvolume stays mounted, and the credentials
    /// are kept.
    ///
    /// Data blocks written since then are not referenced by the restored state, so they
    /// become free space again. The volume is reopened from the device, which replays any
    /// synced intent log, so changes that were synced are kept.
    ///
    /// Refused with `InvalidArgument` while a file is held open or waits for its last hold to
    /// drop (see [`Volume::hold`]): those references are not stored on disk, so a reopen
    /// cannot restore them. The volume is consumed on error too, as with any reopen.
    pub fn abort(self) -> Result<Self> {
        if !self.held.is_empty() || !self.orphans.is_empty() {
            return Err(Error::InvalidArgument);
        }
        let subvolume = self.subvolume;
        let cred = self.cred;
        let dev = self.store.into_device();
        let mut vol = Self::open_subvolume(dev, subvolume)?;
        vol.cred = cred;
        Ok(vol)
    }

    /// The inode number and type at `path`, relative to the root of this subvolume. Empty
    /// components are ignored, so `""` and `"/"` are the root. Returns `None` when a
    /// component is missing or a non-directory is used as a directory.
    pub fn resolve_path(&mut self, path: &str) -> Result<Option<(u64, FileType)>> {
        let mut current = (ROOT_INODE, FileType::Directory);
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if current.1 != FileType::Directory {
                return Ok(None);
            }
            match self.lookup(current.0, part)? {
                Some(entry) => current = (entry.inode, entry.file_type),
                None => return Ok(None),
            }
        }
        Ok(Some(current))
    }

    /// Mounts the default subvolume and verifies every data checksum before returning.
    ///
    /// Metadata is verified by the mount itself, since every reachable node is read to
    /// rebuild the free-space map. This also reads every mapped data block. The returned
    /// report lists any damage. The volume is returned even when the report is not clean,
    /// so the caller can repair it or mount it read-only.
    pub fn open_verified(dev: D) -> Result<(Self, crate::scrub::ScrubReport)> {
        let mut volume = Self::open(dev)?;
        let report = volume.scrub();
        Ok((volume, report))
    }

    /// Mounts subvolume `id`. Subvolume 1 is the default. A snapshot mounts read-only.
    pub fn open_subvolume(dev: D, id: u64) -> Result<Self> {
        let mut store = BlockStore::open(dev)?;
        let read_only = if id == subvolume::DEFAULT_ID {
            false
        } else {
            subvolume::info(&mut store, id)?
                .ok_or(Error::NotFound)?
                .read_only
        };
        store.set_read_only(read_only);
        Ok(Self {
            store,
            subvolume: id,
            cred: Credentials::root(),
            held: Default::default(),
            orphans: Default::default(),
        })
    }

    /// The id of the subvolume this volume is mounted on.
    pub fn subvolume_id(&self) -> u64 {
        self.subvolume
    }

    /// Lists the subvolumes: the default, then every record in id order.
    pub fn subvolumes(&mut self) -> Result<Vec<SubvolumeInfo>> {
        let records = subvolume::list(&mut self.store)?;
        let mut out = Vec::with_capacity(records.len() + 1);
        if !records.iter().any(|s| s.id == subvolume::DEFAULT_ID) {
            out.push(SubvolumeInfo {
                id: subvolume::DEFAULT_ID,
                name: String::from("default"),
                read_only: false,
            });
        }
        out.extend(records);
        Ok(out)
    }

    /// Takes a read-only snapshot of this subvolume, named `name`, and returns its id.
    ///
    /// This copies rather than shares: every inode, directory entry, extended attribute,
    /// and data block is copied into the new subvolume, so the cost is proportional to the
    /// size of the subvolume. Shared, copy-on-write snapshots need reference counts, which
    /// are not built yet (SPEC Appendix B31). The snapshot is durable after `sync` or
    /// `commit`. It can be taken only from a writable subvolume.
    pub fn snapshot(&mut self, name: &str) -> Result<u64> {
        self.copy_subvolume(name, true)
    }

    /// Copies this subvolume into a new one named `name` and returns its id. The copy is
    /// read-only for a snapshot, and writable when `read_only` is false (a read-write
    /// snapshot). Copying works as described for [`Volume::snapshot`].
    pub fn copy_subvolume(&mut self, name: &str, read_only: bool) -> Result<u64> {
        let id = self.new_subvolume_id(name)?;
        let source = self.subvolume;

        // Checkpoint first. Copy-on-write leaves the old nodes and blocks of recent changes
        // allocated until a checkpoint releases them, so a copy made before one can run out of
        // space that the checkpoint would free.
        self.store.commit()?;

        // Every mapped block of the source, as (inode, logical block, physical block). Collected
        // first, so the copy can check its space before it allocates anything.
        let from = self.store.get_tree(tree_id::EXTENT, source)?;
        let mut blocks = Vec::new();
        for (key, value) in btree::range(&mut self.store, &from, 0, Key::MAX)? {
            let run = Extent::decode(&value)?;
            for offset in 0..run.length.get() {
                blocks.push((
                    (key >> 64) as u64,
                    key as u64 + offset,
                    PhysBlock::from_raw(run.physical.get() + offset),
                ));
            }
        }
        // The copy needs a block for each data block and for each node of the new trees, which
        // are about as many as the source's trees have. Twice that, plus a margin, is checked
        // before anything is allocated, so a copy that cannot fit fails with nothing taken.
        let mut source_nodes = Vec::new();
        for tree in [
            tree_id::INODE,
            tree_id::DIRECTORY,
            tree_id::XATTR,
            tree_id::EXTENT,
        ] {
            let root = self.store.get_tree(tree, source)?.root;
            btree::collect_blocks(&mut self.store, root, &mut source_nodes)?;
        }
        let needed = 2 * (blocks.len() as u64 + source_nodes.len() as u64) + 8;
        if self.store.allocator().free_blocks() < needed {
            return Err(Error::NoSpace);
        }

        // The new trees are built here and attached only once every block is copied.
        let mut attached = Vec::new();
        for tree in [tree_id::INODE, tree_id::DIRECTORY, tree_id::XATTR] {
            let from = self.store.get_tree(tree, source)?;
            let items = btree::range(&mut self.store, &from, 0, Key::MAX)?;
            let mut to = Tree::empty(u64::from(tree));
            for (key, value) in items {
                btree::insert(&mut self.store, &mut to, key, &value)?;
            }
            attached.push((tree, to));
        }

        // Extents get their own data blocks, so the snapshot shares nothing with the source.
        // Each block is copied to a block near the previous copy, and consecutive copies are
        // stored as runs, so the copy has the same shape as the source.
        let mut extents = Tree::empty(u64::from(tree_id::EXTENT));
        let mut hint = None;
        let mut open: Option<(u64, u64, Extent)> = None;
        for (ino, index, source_block) in blocks {
            let block = self.store.read_data_block(source_block)?;
            let physical = self.store.alloc_data_block_near(hint)?;
            self.store.write_data_block(physical, &block)?;
            hint = Some(PhysBlock::from_raw(physical.get() + 1));
            // Extend the open run when this block follows it in both file and device.
            open = match open {
                Some((run_ino, start, mut run))
                    if run_ino == ino
                        && start + run.length.get() == index
                        && run.physical.get() + run.length.get() == physical.get() =>
                {
                    run.length = run.length.checked_add(1).ok_or(Error::CorruptNode)?;
                    Some((run_ino, start, run))
                }
                previous => {
                    if let Some((run_ino, start, run)) = previous {
                        btree::insert(
                            &mut self.store,
                            &mut extents,
                            extent::key(run_ino, start),
                            &run.encode(),
                        )?;
                    }
                    Some((
                        ino,
                        index,
                        Extent {
                            physical,
                            length: RunLength::ONE,
                            flags: 0,
                        },
                    ))
                }
            };
        }
        if let Some((run_ino, start, run)) = open {
            btree::insert(
                &mut self.store,
                &mut extents,
                extent::key(run_ino, start),
                &run.encode(),
            )?;
        }
        attached.push((tree_id::EXTENT, extents));

        for (tree, to) in attached {
            self.store.put_tree(tree, id, &to)?;
        }
        subvolume::create(
            &mut self.store,
            &SubvolumeInfo {
                id,
                name: String::from(name),
                read_only,
            },
        )?;
        Ok(id)
    }

    /// Checks that `name` can name a new subvolume, and returns an unused id for it.
    fn new_subvolume_id(&mut self, name: &str) -> Result<u64> {
        if name.is_empty() || name.len() > 255 || name.bytes().any(|b| b == 0) {
            return Err(Error::InvalidName);
        }
        let existing = subvolume::list(&mut self.store)?;
        if existing.iter().any(|s| s.name == name) {
            return Err(Error::AlreadyExists);
        }
        Ok(existing
            .iter()
            .map(|s| s.id)
            .fold(subvolume::DEFAULT_ID, u64::max)
            + 1)
    }

    /// Creates an empty writable subvolume named `name`, with a root directory, and returns
    /// its id. The subvolume is not mounted by this call.
    pub fn create_empty_subvolume(&mut self, name: &str, now: u64) -> Result<u64> {
        let id = self.new_subvolume_id(name)?;
        subvolume::create(
            &mut self.store,
            &SubvolumeInfo {
                id,
                name: String::from(name),
                read_only: false,
            },
        )?;
        let previous = core::mem::replace(&mut self.subvolume, id);
        let created = self.create_root(now);
        self.subvolume = previous;
        created?;
        Ok(id)
    }

    /// Makes a new writable subvolume `name` that starts as a copy of subvolume `source`,
    /// including a snapshot, which is read-only. Returns the device and the new id. Used by
    /// receive, which needs a writable base to apply changes to.
    pub fn copy_subvolume_writable(dev: D, source: u64, name: &str) -> Result<(D, u64)> {
        let mut vol = Volume {
            store: BlockStore::open(dev)?,
            subvolume: source,
            cred: Credentials::root(),
            held: Default::default(),
            orphans: Default::default(),
        };
        let id = vol.copy_subvolume(name, false)?;
        vol.commit()?;
        Ok((vol.into_device(), id))
    }

    /// Deletes subvolume `id`, which may be a snapshot or a writable copy. The default
    /// subvolume cannot be deleted, and neither can the one this volume is mounted on.
    ///
    /// The subvolume's data blocks lose their checksums now. Its trees leave the root tree,
    /// so the next checkpoint releases every block they reached (SPEC B34). Call
    /// [`Volume::commit`] to make the deletion durable and to free the space.
    pub fn delete_subvolume(&mut self, id: u64) -> Result<()> {
        if id == subvolume::DEFAULT_ID || id == self.subvolume {
            return Err(Error::InvalidArgument);
        }
        if subvolume::info(&mut self.store, id)?.is_none() {
            return Err(Error::NotFound);
        }
        let extents = self.store.get_tree(tree_id::EXTENT, id)?;
        for (_, value) in btree::range(&mut self.store, &extents, 0, Key::MAX)? {
            let extent = Extent::decode(&value)?;
            for block in extent.blocks() {
                self.store.free_data_block(block)?;
            }
        }
        quota::remove(&mut self.store, id)?;
        quota::remove_subvolume_owners(&mut self.store, id)?;
        for tree in [
            tree_id::EXTENT,
            tree_id::INODE,
            tree_id::DIRECTORY,
            tree_id::XATTR,
        ] {
            self.store
                .put_tree(tree, id, &Tree::empty(u64::from(tree)))?;
        }
        subvolume::remove(&mut self.store, id)
    }

    /// Sets a quota on the mounted subvolume: at most `limit_blocks` data blocks and
    /// `limit_inodes` inodes. `None` leaves that limit unlimited. The current usage is counted
    /// now, so this also turns the quota on. Only root may set quotas.
    pub fn set_quota(
        &mut self,
        limit_blocks: Option<u64>,
        limit_inodes: Option<u64>,
    ) -> Result<()> {
        if self.cred.uid != 0 {
            return Err(Error::PermissionDenied);
        }
        let used_blocks = self.subvolume_usage(self.subvolume)?.data_blocks;
        let used_inodes = quota::count_inodes(&mut self.store, self.subvolume)?;
        quota::put(
            &mut self.store,
            self.subvolume,
            &Quota {
                limit_blocks: limit_blocks.unwrap_or(quota::UNLIMITED),
                limit_inodes: limit_inodes.unwrap_or(quota::UNLIMITED),
                used_blocks,
                used_inodes,
            },
        )
    }

    /// The quota of the mounted subvolume, if it has one.
    pub fn quota(&mut self) -> Result<Option<Quota>> {
        quota::get(&mut self.store, self.subvolume)
    }

    /// Sets the owner quota of `owner` on the mounted subvolume: at most `limit_blocks` data
    /// blocks and `limit_inodes` inodes among the files it owns. Usage is counted from the
    /// files that exist now. Only root may set quotas. The caller checkpoints.
    pub fn set_owner_quota(
        &mut self,
        owner: Owner,
        limit_blocks: Option<u64>,
        limit_inodes: Option<u64>,
    ) -> Result<()> {
        if self.cred.uid != 0 {
            return Err(Error::PermissionDenied);
        }
        let (used_blocks, used_inodes) = self.owner_usage(owner)?;
        quota::put_owner(
            &mut self.store,
            self.subvolume,
            owner,
            &Quota {
                limit_blocks: limit_blocks.unwrap_or(quota::UNLIMITED),
                limit_inodes: limit_inodes.unwrap_or(quota::UNLIMITED),
                used_blocks,
                used_inodes,
            },
        )
    }

    /// The quotas recorded for every subvolume, the default included, whether or not it is
    /// mounted. A subvolume with no quota and no owner quota is left out. Read only.
    pub fn quota_report(&mut self) -> Result<Vec<SubvolumeQuotas>> {
        let mut out = Vec::new();
        for info in self.subvolumes()? {
            let quota = quota::get(&mut self.store, info.id)?;
            let owners = quota::owner_quotas(&mut self.store, info.id)?;
            if quota.is_some() || !owners.is_empty() {
                out.push(SubvolumeQuotas {
                    subvolume: info.id,
                    name: info.name,
                    quota,
                    owners,
                });
            }
        }
        Ok(out)
    }

    /// The owner quota of `owner` on the mounted subvolume, if it has one.
    pub fn owner_quota(&mut self, owner: Owner) -> Result<Option<Quota>> {
        quota::get_owner(&mut self.store, self.subvolume, owner)
    }

    /// Removes the owner quota of `owner` on the mounted subvolume. Only root may do this.
    pub fn clear_owner_quota(&mut self, owner: Owner) -> Result<()> {
        if self.cred.uid != 0 {
            return Err(Error::PermissionDenied);
        }
        quota::remove_owner(&mut self.store, self.subvolume, owner)
    }

    /// Removes the quota of the mounted subvolume. Only root may do this.
    pub fn clear_quota(&mut self) -> Result<()> {
        if self.cred.uid != 0 {
            return Err(Error::PermissionDenied);
        }
        quota::remove(&mut self.store, self.subvolume)
    }

    /// Counts the blocks that subvolume `id` holds: its tree nodes and its data blocks.
    ///
    /// Blocks are not shared between subvolumes, so these counts add up to the blocks in
    /// use, apart from the superblock, the intent log, and the shared checksum tree. Read
    /// only.
    pub fn subvolume_usage(&mut self, id: u64) -> Result<SubvolumeUsage> {
        let mut usage = SubvolumeUsage::default();
        for tree in [
            tree_id::INODE,
            tree_id::DIRECTORY,
            tree_id::XATTR,
            tree_id::EXTENT,
        ] {
            let handle = self.store.get_tree(tree, id)?;
            let mut nodes = Vec::new();
            btree::collect_blocks(&mut self.store, handle.root, &mut nodes)?;
            usage.metadata_blocks += nodes.len() as u64;
            if tree == tree_id::EXTENT {
                for (_, value) in btree::range(&mut self.store, &handle, 0, Key::MAX)? {
                    usage.data_blocks += Extent::decode(&value)?.length.get();
                }
            }
        }
        Ok(usage)
    }

    /// Grows the filesystem to `total_blocks` blocks. The device must already be that large:
    /// extend the image first. Call [`Volume::commit`] to make the new size durable. Only root
    /// may do this. See [`BlockStore::grow`].
    pub fn grow(&mut self, total_blocks: u64) -> Result<()> {
        if self.cred.uid != 0 {
            return Err(Error::PermissionDenied);
        }
        self.store.grow(total_blocks)
    }

    /// Number of free blocks on the device.
    pub fn free_blocks(&self) -> u64 {
        self.store.allocator().free_blocks()
    }

    /// Counts the references to every reachable block (SPEC B33). Read-only.
    pub fn reference_counts(&mut self) -> Result<alloc::collections::BTreeMap<u64, u32>> {
        crate::refcount::count_references(&mut self.store)
    }

    /// Verifies every checksum on the device, across all subvolumes.
    ///
    /// Reads only. Changes are not committed by this call.
    pub fn scrub(&mut self) -> crate::scrub::ScrubReport {
        crate::scrub::scrub(&mut self.store)
    }

    /// Runs the consistency checker over every subvolume (see [`crate::fsck`]). Read only.
    pub fn fsck(&mut self) -> Result<crate::fsck::FsckReport> {
        crate::fsck::check(&mut self.store)
    }

    /// Repairs what can be repaired without guessing, and checkpoints the result. See
    /// [`crate::fsck::repair`] for what is fixed and what is left.
    pub fn fsck_repair(&mut self, now: u64) -> Result<crate::fsck::RepairSummary> {
        crate::fsck::repair(&mut self.store, now)
    }

    /// Consumes the volume and returns the device, for example to remount it.
    pub fn into_device(self) -> D {
        self.store.into_device()
    }

    /// Filesystem block size in bytes.
    pub fn block_size(&self) -> usize {
        self.store.superblock().block_size as usize
    }

    /// Total number of blocks on the device.
    pub fn total_blocks(&self) -> u64 {
        self.store.superblock().total_blocks
    }

    fn require_dir(&mut self, ino: u64) -> Result<Inode> {
        match inode::get(&mut self.store, self.subvolume, ino)? {
            None => Err(Error::NotFound),
            Some(node) if node.is_dir() => Ok(node),
            Some(_) => Err(Error::NotADirectory),
        }
    }

    fn require_file(&mut self, ino: u64) -> Result<Inode> {
        match inode::get(&mut self.store, self.subvolume, ino)? {
            None => Err(Error::NotFound),
            Some(node) if node.is_dir() => Err(Error::IsADirectory),
            Some(node) if FileType::from_mode(node.mode).is_some_and(FileType::is_special) => {
                Err(Error::InvalidArgument)
            }
            Some(node) => Ok(node),
        }
    }

    /// Returns true if directory `target` is `ancestor` or lies somewhere below it.
    fn is_within(&mut self, ancestor: u64, target: u64) -> Result<bool> {
        let mut stack = alloc::vec![ancestor];
        while let Some(dir) = stack.pop() {
            if dir == target {
                return Ok(true);
            }
            for entry in directory::list(&mut self.store, self.subvolume, dir)? {
                if entry.file_type == FileType::Directory {
                    stack.push(entry.inode);
                }
            }
        }
        Ok(false)
    }

    /// Records an open reference to file `ino`. A held file keeps its data after losing its
    /// last name, so a process that still has it open can read and write it. The FUSE driver
    /// holds a file from open or create until release.
    ///
    /// Holds are kept in memory. A file that is orphaned while held is recorded on disk at the
    /// next checkpoint, so a crash does not leak it. [`Volume::recover_orphans`] releases it
    /// when the image is next mounted.
    pub fn hold(&mut self, ino: u64) -> Result<()> {
        self.existing(ino)?;
        *self.held.entry(ino).or_insert(0) += 1;
        Ok(())
    }

    /// Drops a reference taken with [`Volume::hold`]. When the last reference goes and the file
    /// has no name left, the file is released now.
    pub fn unhold(&mut self, ino: u64) -> Result<()> {
        if let Some(count) = self.held.get_mut(&ino) {
            *count -= 1;
            if *count == 0 {
                self.held.remove(&ino);
            }
        }
        if !self.held.contains_key(&ino) && self.orphans.remove(&ino) {
            self.set_orphan_record(ino, false)?;
            self.release_inode(ino)?;
        }
        Ok(())
    }

    /// Adds or removes the on-disk orphan record of inode `ino`.
    fn set_orphan_record(&mut self, ino: u64, present: bool) -> Result<()> {
        let mut tree = self.store.get_tree(tree_id::ORPHAN, self.subvolume)?;
        if present {
            btree::insert(&mut self.store, &mut tree, Key::from(ino), &[1])?;
        } else {
            btree::delete(&mut self.store, &mut tree, Key::from(ino))?;
        }
        self.store.put_tree(tree_id::ORPHAN, self.subvolume, &tree)
    }

    /// Releases the orphans that the last checkpoint recorded, and checkpoints the result.
    ///
    /// An orphan is recorded when it is unlinked while held, so that a crash cannot leak it.
    /// After a restart no process can still hold one, so its blocks are freed here. Call this
    /// when the image is mounted for use, and not when it is only inspected, since it writes.
    /// Returns how many orphans were released. Needs a writable subvolume.
    pub fn recover_orphans(&mut self) -> Result<u64> {
        let tree = self.store.get_tree(tree_id::ORPHAN, self.subvolume)?;
        let inos: Vec<u64> = btree::range(&mut self.store, &tree, 0, Key::MAX)?
            .into_iter()
            .map(|(key, _)| key as u64)
            .collect();
        for &ino in &inos {
            if self.getattr(ino)?.is_some() {
                self.release_inode(ino)?;
            }
            self.set_orphan_record(ino, false)?;
        }
        self.commit()?;
        Ok(inos.len() as u64)
    }

    /// Disposes of an inode whose link count has just reached zero. It is released now, unless
    /// it is held, in which case it is kept as an orphan and released by the last
    /// [`Volume::unhold`]. `node` carries the new link count, and is written when it is kept.
    fn retire(&mut self, node: &Inode) -> Result<()> {
        if self.held.contains_key(&node.number) {
            inode::put(&mut self.store, self.subvolume, node)?;
            self.orphans.insert(node.number);
            self.set_orphan_record(node.number, true)?;
            Ok(())
        } else {
            self.release_inode(node.number)
        }
    }

    /// Frees everything an inode owns (data blocks, extended attributes) and removes it.
    fn release_inode(&mut self, ino: u64) -> Result<()> {
        let node = inode::get(&mut self.store, self.subvolume, ino)?;
        let blocks = node.as_ref().map_or(0, |node| node.blocks);
        extent::free_file(&mut self.store, self.subvolume, ino)?;
        xattr::remove_all(&mut self.store, self.subvolume, ino)?;
        inode::delete(&mut self.store, self.subvolume, ino)?;
        self.quota_adjust(-(blocks as i64), -1)?;
        match node {
            Some(node) => {
                self.owner_adjust(&Self::owners_of(node.uid, node.gid), -(blocks as i64), -1)
            }
            None => Ok(()),
        }
    }

    /// Allocates an inode number, counting it against the quota first. The new inode belongs
    /// to the caller, so its owner quotas are charged for it.
    fn allocate_inode(&mut self) -> Result<u64> {
        self.quota_check(0, 1)?;
        let owners = Self::owners_of(self.cred.uid, self.cred.gid);
        self.owner_check(&owners, 0, 1)?;
        let ino = inode::allocate(&mut self.store, self.subvolume)?;
        self.quota_adjust(0, 1)?;
        self.owner_adjust(&owners, 0, 1)?;
        Ok(ino)
    }

    /// The owner quotas that apply to a file owned by `uid` and `gid`.
    fn owners_of(uid: u32, gid: u32) -> [Owner; 2] {
        [Owner::User(uid), Owner::Group(gid)]
    }

    /// Fails with [`Error::QuotaExceeded`] if any of `owners` has an owner quota without room
    /// for `blocks` more blocks and `inodes` more inodes. Records nothing.
    fn owner_check(&mut self, owners: &[Owner], blocks: u64, inodes: u64) -> Result<()> {
        for &owner in owners {
            if let Some(quota) = quota::get_owner(&mut self.store, self.subvolume, owner)? {
                let blocks_fit = quota.limit_blocks.saturating_sub(quota.used_blocks) >= blocks;
                let inodes_fit = quota.limit_inodes.saturating_sub(quota.used_inodes) >= inodes;
                if !blocks_fit || !inodes_fit {
                    return Err(Error::QuotaExceeded);
                }
            }
        }
        Ok(())
    }

    /// Records that each of `owners` gained (positive) or lost (negative) blocks and inodes.
    /// Owners without a quota are skipped.
    fn owner_adjust(&mut self, owners: &[Owner], blocks: i64, inodes: i64) -> Result<()> {
        for &owner in owners {
            if let Some(mut quota) = quota::get_owner(&mut self.store, self.subvolume, owner)? {
                quota.used_blocks = quota.used_blocks.saturating_add_signed(blocks);
                quota.used_inodes = quota.used_inodes.saturating_add_signed(inodes);
                quota::put_owner(&mut self.store, self.subvolume, owner, &quota)?;
            }
        }
        Ok(())
    }

    /// Lookup counts of the block read cache since the image was mounted.
    pub fn cache_stats(&self) -> crate::cache::CacheStats {
        self.store.cache_stats()
    }

    /// Hits and misses of the extent lookup cache since the image was mounted.
    pub fn extent_cache_stats(&self) -> (u64, u64) {
        self.store.extent_cache_stats()
    }

    /// Counts the blocks and inodes that `owner` holds in the mounted subvolume.
    fn owner_usage(&mut self, owner: Owner) -> Result<(u64, u64)> {
        let tree = self.store.get_tree(tree_id::INODE, self.subvolume)?;
        let mut blocks = 0;
        let mut inodes = 0;
        // Key 0 is the inode counter, not an inode, so the walk starts at 1.
        for (key, _) in btree::range(&mut self.store, &tree, 1, Key::MAX)? {
            let node = inode::get(&mut self.store, self.subvolume, key as u64)?
                .ok_or(Error::CorruptNode)?;
            let held = match owner {
                Owner::User(uid) => node.uid == uid,
                Owner::Group(gid) => node.gid == gid,
            };
            if held {
                blocks += node.blocks;
                inodes += 1;
            }
        }
        Ok((blocks, inodes))
    }

    /// Fails with [`Error::QuotaExceeded`] if the mounted subvolume has no room for `blocks`
    /// more data blocks and `inodes` more inodes. Records nothing. Without a quota, always
    /// succeeds.
    fn quota_check(&mut self, blocks: u64, inodes: u64) -> Result<()> {
        let Some(quota) = quota::get(&mut self.store, self.subvolume)? else {
            return Ok(());
        };
        let blocks_fit = quota.limit_blocks.saturating_sub(quota.used_blocks) >= blocks;
        let inodes_fit = quota.limit_inodes.saturating_sub(quota.used_inodes) >= inodes;
        if blocks_fit && inodes_fit {
            Ok(())
        } else {
            Err(Error::QuotaExceeded)
        }
    }

    /// Records that the mounted subvolume gained (positive) or lost (negative) data blocks and
    /// inodes. Without a quota, does nothing.
    fn quota_adjust(&mut self, blocks: i64, inodes: i64) -> Result<()> {
        let Some(mut quota) = quota::get(&mut self.store, self.subvolume)? else {
            return Ok(());
        };
        quota.used_blocks = quota.used_blocks.saturating_add_signed(blocks);
        quota.used_inodes = quota.used_inodes.saturating_add_signed(inodes);
        quota::put(&mut self.store, self.subvolume, &quota)
    }

    /// Only the owner or root may change an inode's metadata.
    fn check_owner(&self, node: &Inode) -> Result<()> {
        Self::ensure_mutable(node)?;
        if self.cred.uid == 0 || self.cred.uid == node.uid {
            Ok(())
        } else {
            Err(Error::PermissionDenied)
        }
    }

    /// Refuses a change to an immutable inode, for any caller.
    fn ensure_mutable(node: &Inode) -> Result<()> {
        if node.flags & FLAG_IMMUTABLE != 0 {
            Err(Error::NotPermitted)
        } else {
            Ok(())
        }
    }

    /// Refuses removing or renaming an immutable or append-only inode.
    fn ensure_unlinkable(node: &Inode) -> Result<()> {
        if node.flags & (FLAG_IMMUTABLE | FLAG_APPEND_ONLY) != 0 {
            Err(Error::NotPermitted)
        } else {
            Ok(())
        }
    }

    /// The default ACL of `dir`, which a new child inherits.
    fn default_acl(&mut self, dir: u64) -> Result<Option<Vec<Entry>>> {
        match xattr::get(&mut self.store, self.subvolume, dir, acl::DEFAULT_XATTR)? {
            None => Ok(None),
            Some(bytes) => acl::decode(&bytes).map(Some),
        }
    }

    /// Gives a new inode its inherited access ACL, and its default ACL if it is a directory.
    fn store_acl(&mut self, ino: u64, entries: &[Entry], is_dir: bool) -> Result<()> {
        let bytes = acl::encode(entries);
        xattr::set(
            &mut self.store,
            self.subvolume,
            ino,
            acl::ACCESS_XATTR,
            &bytes,
        )?;
        if is_dir {
            xattr::set(
                &mut self.store,
                self.subvolume,
                ino,
                acl::DEFAULT_XATTR,
                &bytes,
            )?;
        }
        Ok(())
    }

    fn existing(&mut self, ino: u64) -> Result<Inode> {
        inode::get(&mut self.store, self.subvolume, ino)?.ok_or(Error::NotFound)
    }

    /// Checks `want` for `node` against its ACL if it has one, and its mode bits otherwise.
    fn check(&mut self, node: &Inode, want: u32) -> Result<()> {
        // An immutable inode refuses every write, including a directory's entries.
        if want & permissions::WRITE != 0 && node.flags & FLAG_IMMUTABLE != 0 {
            return Err(Error::NotPermitted);
        }
        let granted = match xattr::get(
            &mut self.store,
            self.subvolume,
            node.number,
            acl::ACCESS_XATTR,
        )? {
            None => permissions::allowed(node, self.cred, want),
            Some(bytes) => acl::allowed(&acl::decode(&bytes)?, node, self.cred, want),
        };
        if granted {
            Ok(())
        } else {
            Err(Error::PermissionDenied)
        }
    }

    /// Largest symlink target that fits inline with its inode.
    fn max_inline(&self) -> usize {
        max_value_len(self.block_size()).saturating_sub(HEADER_LEN)
    }

    fn find(&mut self, parent: u64, name: &str) -> Result<DirEntry> {
        directory::lookup(&mut self.store, self.subvolume, parent, name)?.ok_or(Error::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MemDevice;
    use crate::mkfs::{FormatOptions, format};

    const PERMS: u32 = 0o644;

    fn fresh_volume() -> Volume<MemDevice> {
        let mut dev = MemDevice::new(1024 * 1024);
        format(
            &mut dev,
            &FormatOptions {
                block_size: 1024,
                uuid: [9; 16],
                dir_hash_key: [7; 16],
                creation_time: 0,
                log_blocks: 16,
            },
        )
        .unwrap();
        let mut volume = Volume::open(dev).unwrap();
        volume.create_root(0).unwrap();
        volume
    }

    fn names(entries: &[DirEntry]) -> Vec<String> {
        let mut names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
        names.sort();
        names
    }

    #[test]
    fn root_directory_exists_with_two_links() {
        let mut vol = fresh_volume();
        let root = vol.getattr(ROOT_INODE).unwrap().unwrap();
        assert!(root.is_dir());
        assert_eq!(root.nlink, 2);
        assert_eq!(vol.create_root(0), Err(Error::AlreadyExists));
    }

    #[test]
    fn create_lookup_and_readdir() {
        let mut vol = fresh_volume();
        let dir = vol
            .create(ROOT_INODE, "docs", FileType::Directory, 0o755, 1)
            .unwrap();
        let file = vol
            .create(ROOT_INODE, "notes.txt", FileType::Regular, PERMS, 2)
            .unwrap();
        assert_ne!(dir, file);

        let found = vol.lookup(ROOT_INODE, "notes.txt").unwrap().unwrap();
        assert_eq!(found.inode, file);
        assert_eq!(found.file_type, FileType::Regular);
        assert_eq!(vol.lookup(ROOT_INODE, "missing").unwrap(), None);

        let root_entries = vol.readdir(ROOT_INODE).unwrap();
        assert_eq!(names(&root_entries), ["docs", "notes.txt"]);

        let node = vol.getattr(file).unwrap().unwrap();
        assert_eq!(node.mode, crate::inode::S_IFREG | PERMS);
        assert_eq!(node.nlink, 1);
        // The root gained a link for the new subdirectory.
        assert_eq!(vol.getattr(ROOT_INODE).unwrap().unwrap().nlink, 3);
    }

    #[test]
    fn invalid_operations_are_rejected() {
        let mut vol = fresh_volume();
        let file = vol
            .create(ROOT_INODE, "f", FileType::Regular, PERMS, 0)
            .unwrap();

        assert_eq!(
            vol.create(ROOT_INODE, "f", FileType::Regular, PERMS, 0),
            Err(Error::AlreadyExists)
        );
        assert_eq!(
            vol.create(file, "child", FileType::Regular, PERMS, 0),
            Err(Error::NotADirectory)
        );
        assert_eq!(
            vol.create(ROOT_INODE, "a/b", FileType::Regular, PERMS, 0),
            Err(Error::InvalidName)
        );
        assert_eq!(
            vol.create(999, "x", FileType::Regular, PERMS, 0),
            Err(Error::NotFound)
        );
    }

    #[test]
    fn unlink_frees_the_inode_and_rmdir_requires_empty_directories() {
        let mut vol = fresh_volume();
        let dir = vol
            .create(ROOT_INODE, "d", FileType::Directory, 0o755, 0)
            .unwrap();
        let file = vol
            .create(dir, "inner", FileType::Regular, PERMS, 0)
            .unwrap();

        assert_eq!(vol.rmdir(ROOT_INODE, "d", 0), Err(Error::DirectoryNotEmpty));
        assert_eq!(vol.unlink(ROOT_INODE, "d", 0), Err(Error::IsADirectory));
        assert_eq!(vol.rmdir(ROOT_INODE, "d", 0), Err(Error::DirectoryNotEmpty));

        vol.unlink(dir, "inner", 5).unwrap();
        assert_eq!(vol.getattr(file).unwrap(), None);

        vol.rmdir(ROOT_INODE, "d", 6).unwrap();
        assert_eq!(vol.lookup(ROOT_INODE, "d").unwrap(), None);
        assert_eq!(vol.getattr(ROOT_INODE).unwrap().unwrap().nlink, 2);
    }

    #[test]
    fn inode_numbers_survive_remount() {
        let mut vol = fresh_volume();
        let first = vol
            .create(ROOT_INODE, "a", FileType::Regular, PERMS, 0)
            .unwrap();
        let second = vol
            .create(ROOT_INODE, "b", FileType::Regular, PERMS, 0)
            .unwrap();
        vol.sync().unwrap();

        let mut vol = Volume::open(vol.into_device()).unwrap();
        assert_eq!(vol.lookup(ROOT_INODE, "a").unwrap().unwrap().inode, first);
        assert_eq!(vol.lookup(ROOT_INODE, "b").unwrap().unwrap().inode, second);
        let third = vol
            .create(ROOT_INODE, "c", FileType::Regular, PERMS, 0)
            .unwrap();
        assert!(third > second);
    }

    #[test]
    fn unsynced_changes_are_lost_on_crash() {
        let mut vol = fresh_volume();
        vol.create(ROOT_INODE, "gone", FileType::Regular, PERMS, 0)
            .unwrap();
        let mut vol = Volume::open(vol.into_device()).unwrap();
        assert_eq!(vol.lookup(ROOT_INODE, "gone").unwrap(), None);
    }

    #[test]
    fn large_directory_survives_splits_and_remount() {
        let mut vol = fresh_volume();
        for i in 0..200 {
            vol.create(
                ROOT_INODE,
                &alloc::format!("file-{i:03}"),
                FileType::Regular,
                PERMS,
                0,
            )
            .unwrap();
            if i % 20 == 19 {
                vol.sync().unwrap();
            }
        }
        vol.commit().unwrap();

        let mut vol = Volume::open(vol.into_device()).unwrap();
        assert_eq!(vol.readdir(ROOT_INODE).unwrap().len(), 200);
        for i in 0..200 {
            let name = alloc::format!("file-{i:03}");
            assert!(vol.lookup(ROOT_INODE, &name).unwrap().is_some());
        }
    }

    fn new_file(vol: &mut Volume<MemDevice>, name: &str) -> u64 {
        vol.create(ROOT_INODE, name, FileType::Regular, PERMS, 0)
            .unwrap()
    }

    #[test]
    fn write_then_read_across_block_boundaries() {
        let mut vol = fresh_volume();
        let file = new_file(&mut vol, "data");
        let data: Vec<u8> = (0..2500).map(|i| (i % 251) as u8).collect();

        assert_eq!(vol.write(file, 100, &data, 1).unwrap(), 2500);
        assert_eq!(vol.getattr(file).unwrap().unwrap().size, 2600);
        assert_eq!(vol.read(file, 100, 2500).unwrap(), data);
        assert_eq!(vol.read(file, 0, 100).unwrap(), alloc::vec![0u8; 100]);
    }

    #[test]
    fn partial_overwrite_keeps_neighbouring_bytes() {
        let mut vol = fresh_volume();
        let file = new_file(&mut vol, "rmw");
        vol.write(file, 0, b"abcdefgh", 1).unwrap();
        vol.write(file, 2, b"XY", 2).unwrap();
        assert_eq!(vol.read(file, 0, 8).unwrap(), b"abXYefgh");
    }

    #[test]
    fn holes_read_as_zeros_and_reads_stop_at_eof() {
        let mut vol = fresh_volume();
        let file = new_file(&mut vol, "sparse");
        vol.write(file, 5000, b"tail", 1).unwrap();

        let mut expected = alloc::vec![0u8; 5000];
        expected.extend_from_slice(b"tail");
        assert_eq!(vol.read(file, 0, 5004).unwrap(), expected);
        assert_eq!(vol.read(file, 5004, 10).unwrap(), Vec::<u8>::new());
        assert_eq!(vol.read(file, 5001, 100).unwrap(), b"ail");
    }

    #[test]
    fn data_survives_sync_and_remount_without_being_overwritten() {
        let mut vol = fresh_volume();
        let first = new_file(&mut vol, "first");
        vol.write(first, 0, &alloc::vec![0xAA; 3000], 1).unwrap();
        vol.sync().unwrap();

        // Remount, then write a second file. Its blocks must not reuse the first file's.
        let mut vol = Volume::open(vol.into_device()).unwrap();
        assert_eq!(vol.read(first, 0, 3000).unwrap(), alloc::vec![0xAA; 3000]);
        let second = new_file(&mut vol, "second");
        vol.write(second, 0, &alloc::vec![0x55; 3000], 2).unwrap();
        vol.sync().unwrap();

        let mut vol = Volume::open(vol.into_device()).unwrap();
        assert_eq!(vol.read(first, 0, 3000).unwrap(), alloc::vec![0xAA; 3000]);
        assert_eq!(vol.read(second, 0, 3000).unwrap(), alloc::vec![0x55; 3000]);
    }

    #[test]
    fn writing_a_directory_or_reading_it_is_rejected() {
        let mut vol = fresh_volume();
        assert_eq!(vol.write(ROOT_INODE, 0, b"x", 0), Err(Error::IsADirectory));
        assert_eq!(vol.read(ROOT_INODE, 0, 1), Err(Error::IsADirectory));
    }

    #[test]
    fn unlink_frees_data_blocks() {
        let mut vol = fresh_volume();
        vol.commit().unwrap();
        let baseline = vol.free_blocks();

        let file = new_file(&mut vol, "big");
        vol.write(file, 0, &alloc::vec![7u8; 5 * 1024], 1).unwrap();
        vol.commit().unwrap();
        assert!(vol.free_blocks() < baseline);

        vol.unlink(ROOT_INODE, "big", 2).unwrap();
        vol.commit().unwrap();
        assert_eq!(vol.free_blocks(), baseline);
    }

    #[test]
    fn rewriting_a_file_does_not_leak_blocks() {
        let mut vol = fresh_volume();
        vol.commit().unwrap();
        let baseline = vol.free_blocks();

        let file = new_file(&mut vol, "churn");
        vol.commit().unwrap();
        for round in 0..10u8 {
            vol.write(file, 0, &alloc::vec![round; 3 * 1024], round.into())
                .unwrap();
            vol.commit().unwrap();
        }
        assert_eq!(vol.read(file, 0, 1).unwrap(), [9]);

        vol.unlink(ROOT_INODE, "churn", 0).unwrap();
        vol.commit().unwrap();
        assert_eq!(vol.free_blocks(), baseline);
    }
}
