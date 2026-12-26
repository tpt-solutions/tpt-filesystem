// SPDX-License-Identifier: MIT OR Apache-2.0
//! Inode records and the per-subvolume inode table (SPEC.md section 4, Appendix B1).
//!
//! Each inode is one item in the subvolume's inode tree, keyed by inode number. The
//! value is the 128-byte header followed by inline data. Its checksum covers the whole
//! value. Key 0 is not an inode: it holds the next free inode number.

use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::btree::{self, Key, NodeStore};
use crate::checksum::ChecksumAlgorithm;
use crate::error::{Error, Result};
use crate::layout::{get_u32, get_u64, put_u32, put_u64};
use crate::store::{BlockStore, tree_id};

/// Inode number of a subvolume's root directory (Appendix B1).
pub const ROOT_INODE: u64 = 2;
/// First inode number handed out to new files (0 invalid, 1 reserved, 2 root).
pub const FIRST_USER_INODE: u64 = 3;

/// File attribute: the inode cannot be changed, linked, renamed, or removed. Values match
/// Linux `FS_IMMUTABLE_FL`, so a future FUSE flags ioctl can pass them through.
pub const FLAG_IMMUTABLE: u32 = 0x10;
/// File attribute: data can only be appended, and the inode cannot be removed or renamed.
/// Matches Linux `FS_APPEND_FL`.
pub const FLAG_APPEND_ONLY: u32 = 0x20;
/// File attribute: backup tools skip the inode. Matches Linux `FS_NODUMP_FL`.
pub const FLAG_NODUMP: u32 = 0x40;
/// Every attribute flag this build knows. Other bits are refused.
pub const KNOWN_FLAGS: u32 = FLAG_IMMUTABLE | FLAG_APPEND_ONLY | FLAG_NODUMP;

const COUNTER_KEY: Key = 0;
/// Length of the fixed inode header. Inline data follows it.
pub const HEADER_LEN: usize = 128;
const HEADER: usize = HEADER_LEN;
const CHECKSUM: usize = 96;

/// POSIX file-type bits in `mode`.
pub const S_IFMT: u32 = 0o170_000;
/// Regular file type bits.
pub const S_IFREG: u32 = 0o100_000;
/// Directory type bits.
pub const S_IFDIR: u32 = 0o040_000;
/// Set-user-ID bit (mode bits, not the file type).
pub const S_ISUID: u32 = 0o4000;
/// Set-group-ID bit.
pub const S_ISGID: u32 = 0o2000;
/// Sticky bit: in a directory, only the owner of an entry (or of the directory) may remove
/// or rename it.
pub const S_ISVTX: u32 = 0o1000;
/// Group-execute bit. With S_ISGID set, it marks mandatory locking; chown clears S_ISGID
/// only when it is set.
pub const S_IXGRP: u32 = 0o010;
/// Symbolic link type bits.
pub const S_IFLNK: u32 = 0o120_000;
/// Character device type bits.
pub const S_IFCHR: u32 = 0o020_000;
/// Block device type bits.
pub const S_IFBLK: u32 = 0o060_000;
/// FIFO (named pipe) type bits.
pub const S_IFIFO: u32 = 0o010_000;
/// Socket type bits.
pub const S_IFSOCK: u32 = 0o140_000;

/// File type as stored in directory entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FileType {
    /// Regular file.
    Regular = 1,
    /// Directory.
    Directory = 2,
    /// Symbolic link.
    Symlink = 3,
    /// Character device. Its device number is kept in the inode.
    CharDevice = 4,
    /// Block device. Its device number is kept in the inode.
    BlockDevice = 5,
    /// FIFO (named pipe).
    Fifo = 6,
    /// Unix-domain socket node.
    Socket = 7,
}

impl FileType {
    /// Maps an on-disk file type byte to a [`FileType`].
    pub fn from_u8(id: u8) -> Result<Self> {
        match id {
            1 => Ok(Self::Regular),
            2 => Ok(Self::Directory),
            3 => Ok(Self::Symlink),
            4 => Ok(Self::CharDevice),
            5 => Ok(Self::BlockDevice),
            6 => Ok(Self::Fifo),
            7 => Ok(Self::Socket),
            _ => Err(Error::CorruptNode),
        }
    }

    /// Returns the type bits for `mode`.
    pub fn mode_bits(self) -> u32 {
        match self {
            Self::Regular => S_IFREG,
            Self::Directory => S_IFDIR,
            Self::Symlink => S_IFLNK,
            Self::CharDevice => S_IFCHR,
            Self::BlockDevice => S_IFBLK,
            Self::Fifo => S_IFIFO,
            Self::Socket => S_IFSOCK,
        }
    }

    /// Returns the file type encoded in `mode`, or `None` for unsupported types.
    pub fn from_mode(mode: u32) -> Option<Self> {
        match mode & S_IFMT {
            S_IFREG => Some(Self::Regular),
            S_IFDIR => Some(Self::Directory),
            S_IFLNK => Some(Self::Symlink),
            S_IFCHR => Some(Self::CharDevice),
            S_IFBLK => Some(Self::BlockDevice),
            S_IFIFO => Some(Self::Fifo),
            S_IFSOCK => Some(Self::Socket),
            _ => None,
        }
    }

    /// Returns true for devices, FIFOs, and sockets: files with no data of their own.
    pub fn is_special(self) -> bool {
        matches!(
            self,
            Self::CharDevice | Self::BlockDevice | Self::Fifo | Self::Socket
        )
    }
}

/// Inode metadata and inline data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inode {
    /// Inode number within its subvolume.
    pub number: u64,
    /// POSIX mode: type bits plus permissions.
    pub mode: u32,
    /// Hard link count. Directories start at 2 (SPEC.md B1 convention).
    pub nlink: u32,
    /// Owner user ID.
    pub uid: u32,
    /// Owner group ID.
    pub gid: u32,
    /// File size in bytes.
    pub size: u64,
    /// Blocks allocated to the file.
    pub blocks: u64,
    /// Access time in nanoseconds.
    pub atime: u64,
    /// Modification time in nanoseconds.
    pub mtime: u64,
    /// Change time in nanoseconds.
    pub ctime: u64,
    /// Birth time in nanoseconds.
    pub btime: u64,
    /// Extent tree root (0 if none).
    pub extent_tree_ptr: u64,
    /// Extended attribute tree root (0 if none).
    pub xattr_tree_ptr: u64,
    /// File attribute flags (immutable, append-only, and so on).
    pub flags: u32,
    /// Generation number, for NFS handles.
    pub generation: u32,
    /// Inline data for small files.
    pub inline_data: Vec<u8>,
}

impl Inode {
    /// Creates an inode with the given number and mode, and all times set to `now`.
    pub fn new(number: u64, mode: u32, now: u64) -> Self {
        let is_dir = mode & S_IFMT == S_IFDIR;
        Self {
            number,
            mode,
            nlink: if is_dir { 2 } else { 1 },
            uid: 0,
            gid: 0,
            size: 0,
            blocks: 0,
            atime: now,
            mtime: now,
            ctime: now,
            btime: now,
            extent_tree_ptr: 0,
            xattr_tree_ptr: 0,
            flags: 0,
            generation: 0,
            inline_data: Vec::new(),
        }
    }

    /// Returns true if this inode is a directory.
    pub fn is_dir(&self) -> bool {
        self.mode & S_IFMT == S_IFDIR
    }

    /// Serializes the inode, including its checksum.
    pub fn encode(&self, alg: ChecksumAlgorithm) -> Result<Vec<u8>> {
        let mut b = alloc::vec![0u8; HEADER + self.inline_data.len()];
        put_u64(&mut b, 0, self.number);
        put_u32(&mut b, 8, self.mode);
        put_u32(&mut b, 12, self.nlink);
        put_u32(&mut b, 16, self.uid);
        put_u32(&mut b, 20, self.gid);
        put_u64(&mut b, 24, self.size);
        put_u64(&mut b, 32, self.blocks);
        put_u64(&mut b, 40, self.atime);
        put_u64(&mut b, 48, self.mtime);
        put_u64(&mut b, 56, self.ctime);
        put_u64(&mut b, 64, self.btime);
        put_u64(&mut b, 72, self.extent_tree_ptr);
        put_u64(&mut b, 80, self.xattr_tree_ptr);
        put_u32(&mut b, 88, self.flags);
        put_u32(&mut b, 92, self.generation);
        b[HEADER..].copy_from_slice(&self.inline_data);

        let checksum = alg.checksum_field(&b)?;
        b[CHECKSUM..CHECKSUM + 32].copy_from_slice(&checksum);
        Ok(b)
    }

    /// Parses and verifies an encoded inode.
    pub fn decode(bytes: &[u8], alg: ChecksumAlgorithm) -> Result<Self> {
        if bytes.len() < HEADER {
            return Err(Error::CorruptNode);
        }
        let mut stored = [0u8; 32];
        stored.copy_from_slice(&bytes[CHECKSUM..CHECKSUM + 32]);
        let mut zeroed = bytes.to_vec();
        zeroed[CHECKSUM..CHECKSUM + 32].fill(0);
        alg.verify(&zeroed, &stored)?;

        Ok(Self {
            number: get_u64(bytes, 0),
            mode: get_u32(bytes, 8),
            nlink: get_u32(bytes, 12),
            uid: get_u32(bytes, 16),
            gid: get_u32(bytes, 20),
            size: get_u64(bytes, 24),
            blocks: get_u64(bytes, 32),
            atime: get_u64(bytes, 40),
            mtime: get_u64(bytes, 48),
            ctime: get_u64(bytes, 56),
            btime: get_u64(bytes, 64),
            extent_tree_ptr: get_u64(bytes, 72),
            xattr_tree_ptr: get_u64(bytes, 80),
            flags: get_u32(bytes, 88),
            generation: get_u32(bytes, 92),
            inline_data: bytes[HEADER..].to_vec(),
        })
    }
}

/// Looks up inode `ino` in subvolume `subvol`. Inode 0 never exists.
pub fn get<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
) -> Result<Option<Inode>> {
    if ino == 0 {
        return Ok(None);
    }
    let tree = store.get_tree(tree_id::INODE, subvol)?;
    let alg = store.checksum_algorithm();
    match btree::get(store, &tree, Key::from(ino))? {
        None => Ok(None),
        Some(bytes) => Inode::decode(&bytes, alg).map(Some),
    }
}

/// Writes `inode` to the inode table, replacing any previous record.
pub fn put<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64, inode: &Inode) -> Result<()> {
    let mut tree = store.get_tree(tree_id::INODE, subvol)?;
    let alg = store.checksum_algorithm();
    btree::insert(
        store,
        &mut tree,
        Key::from(inode.number),
        &inode.encode(alg)?,
    )?;
    store.put_tree(tree_id::INODE, subvol, &tree)
}

/// Removes inode `ino` from the inode table, if present.
pub fn delete<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64, ino: u64) -> Result<()> {
    let mut tree = store.get_tree(tree_id::INODE, subvol)?;
    btree::delete(store, &mut tree, Key::from(ino))?;
    store.put_tree(tree_id::INODE, subvol, &tree)
}

/// Returns the next unused inode number and advances the counter.
pub fn allocate<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64) -> Result<u64> {
    let mut tree = store.get_tree(tree_id::INODE, subvol)?;
    let next = match btree::get(store, &tree, COUNTER_KEY)? {
        None => FIRST_USER_INODE,
        Some(bytes) => decode_u64(&bytes)?,
    };
    let following = next.checked_add(1).ok_or(Error::SequenceOverflow)?;
    btree::insert(store, &mut tree, COUNTER_KEY, &following.to_le_bytes())?;
    store.put_tree(tree_id::INODE, subvol, &tree)?;
    Ok(next)
}

fn decode_u64(bytes: &[u8]) -> Result<u64> {
    let bytes: [u8; 8] = bytes.try_into().map_err(|_| Error::CorruptNode)?;
    Ok(u64::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MemDevice;
    use crate::mkfs::{FormatOptions, format};

    fn store() -> BlockStore<MemDevice> {
        let mut dev = MemDevice::new(512 * 1024);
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
        BlockStore::open(dev).unwrap()
    }

    #[test]
    fn header_fields_sit_at_their_on_disk_offsets() {
        let alg = ChecksumAlgorithm::Crc32c;
        let mut inode = Inode::new(0x0101, S_IFREG | 0o600, 0x0202);
        inode.size = 0x0303;
        inode.blocks = 0x0404;
        inode.extent_tree_ptr = 0x0505;
        inode.xattr_tree_ptr = 0x0606;
        inode.flags = FLAG_NODUMP;
        inode.generation = 0x0707;
        let b = inode.encode(alg).unwrap();
        assert_eq!(
            b.len(),
            HEADER_LEN,
            "no inline data means exactly the header"
        );
        assert_eq!(get_u64(&b, 0), 0x0101, "number at 0");
        assert_eq!(get_u32(&b, 8), S_IFREG | 0o600, "mode at 8");
        assert_eq!(get_u64(&b, 24), 0x0303, "size at 24");
        assert_eq!(get_u64(&b, 32), 0x0404, "blocks at 32");
        assert_eq!(get_u64(&b, 72), 0x0505, "extent tree pointer at 72");
        assert_eq!(get_u64(&b, 80), 0x0606, "xattr tree pointer at 80");
        assert_eq!(get_u32(&b, 88), FLAG_NODUMP, "flags at 88");
        assert_eq!(get_u32(&b, 92), 0x0707, "generation at 92");
    }

    #[test]
    fn inode_round_trips_and_detects_corruption() {
        let alg = ChecksumAlgorithm::Crc32c;
        let mut inode = Inode::new(7, S_IFREG | 0o644, 99);
        inode.size = 12;
        inode.inline_data = alloc::vec![1, 2, 3];
        let mut bytes = inode.encode(alg).unwrap();
        assert_eq!(Inode::decode(&bytes, alg).unwrap(), inode);

        bytes[40] ^= 1;
        assert_eq!(Inode::decode(&bytes, alg), Err(Error::ChecksumMismatch));
    }

    #[test]
    fn new_directories_start_with_two_links() {
        assert_eq!(Inode::new(2, S_IFDIR | 0o755, 0).nlink, 2);
        assert_eq!(Inode::new(3, S_IFREG | 0o644, 0).nlink, 1);
    }

    #[test]
    fn file_type_mode_mapping() {
        assert_eq!(
            FileType::from_mode(S_IFDIR | 0o700),
            Some(FileType::Directory)
        );
        // 0o070000 is not an assigned file type.
        assert_eq!(FileType::from_mode(0o070_000), None);
        assert_eq!(FileType::from_u8(0), Err(Error::CorruptNode));
    }

    #[test]
    fn allocate_hands_out_increasing_numbers_from_the_first_user_inode() {
        let mut store = store();
        assert_eq!(allocate(&mut store, 1).unwrap(), FIRST_USER_INODE);
        assert_eq!(allocate(&mut store, 1).unwrap(), FIRST_USER_INODE + 1);
    }

    #[test]
    fn put_get_delete_round_trip() {
        let mut store = store();
        let inode = Inode::new(5, S_IFREG | 0o600, 1);
        put(&mut store, 1, &inode).unwrap();
        assert_eq!(get(&mut store, 1, 5).unwrap(), Some(inode));
        assert_eq!(get(&mut store, 1, 0).unwrap(), None);

        delete(&mut store, 1, 5).unwrap();
        assert_eq!(get(&mut store, 1, 5).unwrap(), None);
    }

    #[test]
    fn subvolumes_have_separate_inode_spaces() {
        let mut store = store();
        put(&mut store, 1, &Inode::new(9, S_IFREG, 0)).unwrap();
        assert_eq!(get(&mut store, 2, 9).unwrap(), None);
    }
}
