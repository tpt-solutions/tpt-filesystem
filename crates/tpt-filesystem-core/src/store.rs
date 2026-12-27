// SPDX-License-Identifier: MIT OR Apache-2.0
//! Block store: copy-on-write node storage over a [`BlockDevice`] (SPEC.md section 5).
//!
//! The store owns the device, the superblock, the root tree (tree of trees), the
//! free-space allocator, and the intent log.
//!
//! Two durability levels:
//! - [`BlockStore::sync`] logs the node images written since the last checkpoint and a
//!   commit record. The state survives a crash, and mount replays it.
//! - [`BlockStore::commit`] is a checkpoint: it writes the superblock, reclaims freed
//!   blocks, and resets the log.
//!
//! Freed nodes are reused only after a checkpoint. Blocks allocated by an unsynced
//! transaction are not referenced by any durable root, so a crash leaks them, and the
//! next mount's reachability walk reclaims them.

use alloc::vec::Vec;

use crate::allocator::Allocator;
use crate::block::BlockDevice;
use crate::btree::{self, Key, NodeStore, Tree};
use crate::cache::{self, BlockCache, CacheStats};
use crate::checksum::ChecksumAlgorithm;
use crate::error::{Error, Result};
use crate::extent::{self, Extent};
use crate::intent_log::{self, IntentLog, LoggedTxn};
use crate::layout::SUPERBLOCK_SIZE;
use crate::refcount;
use crate::refined::PhysBlock;
use crate::superblock::{SUPERBLOCK_COPIES, Superblock, read_newest, write_superblock};

/// Tree identifiers used as the first field of root-tree keys (SPEC.md section 4).
pub mod tree_id {
    /// Directory tree.
    pub const DIRECTORY: u32 = 1;
    /// Inode tree.
    pub const INODE: u32 = 2;
    /// Extent tree.
    pub const EXTENT: u32 = 3;
    /// Free-space tree.
    pub const FREE_SPACE: u32 = 4;
    /// Checksum tree.
    pub const CHECKSUM: u32 = 5;
    /// Subvolume tree.
    pub const SUBVOLUME: u32 = 6;
    /// Quota tree.
    pub const QUOTA: u32 = 7;
    /// Extended-attribute tree.
    pub const XATTR: u32 = 8;
    /// Orphaned inodes: unlinked files that were still held open when the image was last
    /// checkpointed. Keyed by inode number, with a one-byte placeholder value. Mount releases
    /// them, since no process can still hold them after a restart.
    pub const ORPHAN: u32 = 9;
}

const ROOT_TREE_TYPE: u64 = 0;

/// First block after the superblock copies. The intent log starts here.
pub(crate) fn first_data_block(block_size: u32) -> u64 {
    ((SUPERBLOCK_COPIES * SUPERBLOCK_SIZE) as u64).div_ceil(u64::from(block_size))
}

fn root_key(tree_id: u32, subvolume: u64) -> Key {
    (Key::from(tree_id) << 64) | Key::from(subvolume)
}

fn decode_ptr(value: &[u8]) -> Result<u64> {
    let bytes: [u8; 8] = value.try_into().map_err(|_| Error::CorruptNode)?;
    Ok(u64::from_le_bytes(bytes))
}

/// What [`BlockStore::open`] did with the intent log. Checked by `fsck`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Recovery {
    /// The log header was damaged, so the log was discarded. Changes that were only in the
    /// log are lost, and the image may be older than the last acknowledged sync.
    pub log_discarded: bool,
    /// Committed transactions replayed at mount.
    pub replayed: usize,
}

/// Copy-on-write block store over a device.
pub struct BlockStore<D: BlockDevice> {
    dev: D,
    sb: Superblock,
    root_tree: Tree,
    allocator: Allocator,
    /// Blocks allocated since the last checkpoint, whether or not they are still in use.
    allocated: Vec<u64>,
    dirty: Vec<(u64, Vec<u8>)>,
    synced_root: u64,
    log: IntentLog,
    data_start: u64,
    read_only: bool,
    cache: BlockCache,
    extent_cache: extent::LookupCache,
    /// Data checksum changes not yet applied to the checksum tree, by block: `Some` sets the
    /// checksum, `None` removes it. Applied in one batch by [`BlockStore::flush_checksums`].
    pending_checksums: alloc::collections::BTreeMap<u64, Option<Vec<u8>>>,
    /// What the intent log recovery did at mount.
    recovery: Recovery,
}

impl<D: BlockDevice> BlockStore<D> {
    /// Mounts the device.
    ///
    /// Reads the newest superblock and scans the intent log. Committed transactions
    /// built on that superblock are replayed and checkpointed. Then the free-space map
    /// is rebuilt by walking every tree reachable from the root tree, verifying each
    /// node's checksum. A corrupted reachable node makes mount fail.
    pub fn open(mut dev: D) -> Result<Self> {
        let sb = read_newest(&mut dev)?;
        let bs = u64::from(sb.block_size);
        if sb.total_blocks > dev.size_bytes() / bs {
            return Err(Error::OutOfBounds);
        }
        let log_block = sb.intent_log_ptr;
        let data_start = log_block
            .checked_add(sb.intent_log_bytes.div_ceil(bs))
            .ok_or(Error::InvalidPointer)?;
        if log_block < first_data_block(sb.block_size) || data_start > sb.total_blocks {
            return Err(Error::InvalidPointer);
        }

        let (log, txns, log_discarded) = IntentLog::open(
            &mut dev,
            log_block * bs,
            sb.intent_log_bytes,
            sb.checksum_algorithm,
        )?;
        let root_tree = Tree::from_root(sb.root_tree_ptr, ROOT_TREE_TYPE);
        let synced_root = sb.root_tree_ptr;
        let cache_blocks = cache::default_capacity(sb.block_size as usize);
        let mut store = Self {
            dev,
            sb,
            root_tree,
            allocator: Allocator::new_empty(),
            allocated: Vec::new(),
            dirty: Vec::new(),
            synced_root,
            log,
            data_start,
            read_only: false,
            cache: BlockCache::new(cache_blocks),
            extent_cache: extent::LookupCache::default(),
            pending_checksums: Default::default(),
            recovery: Recovery {
                log_discarded,
                replayed: 0,
            },
        };

        // Replay transactions built on the superblock we read. Older ones are already
        // reflected in a later superblock.
        let base = store.sb.transaction_seq;
        let replay: Vec<LoggedTxn> = txns.into_iter().filter(|t| t.base_seq == base).collect();
        store.recovery.replayed = replay.len();
        for txn in &replay {
            for (ptr, image) in &txn.nodes {
                store.check_node_ptr(*ptr)?;
                if image.len() != store.block_size() {
                    return Err(Error::CorruptNode);
                }
                store.cache.remove(*ptr);
                store.dev.write_at(*ptr * bs, image)?;
            }
        }
        if let Some(last) = replay.last() {
            store.root_tree = Tree::from_root(last.root, ROOT_TREE_TYPE);
            // The allocator is rebuilt from the replayed root, so the next checkpoint must
            // release blocks relative to that root, not the superblock's stale one.
            store.sb.root_tree_ptr = last.root;
        }

        store.rebuild_allocator()?;
        if replay.is_empty() {
            store.log.reset(&mut store.dev)?;
        } else {
            store.commit()?;
        }
        Ok(store)
    }

    fn rebuild_allocator(&mut self) -> Result<()> {
        let root_tree = self.root_tree;
        let mut used = Vec::new();
        btree::collect_blocks(self, root_tree.root, &mut used)?;
        for (key, value) in btree::range(self, &root_tree, 0, Key::MAX)? {
            let ptr = decode_ptr(&value)?;
            btree::collect_blocks(self, ptr, &mut used)?;
            if (key >> 64) as u32 == tree_id::EXTENT {
                self.collect_extent_data(ptr, &mut used)?;
            }
        }
        self.allocator = Allocator::from_used(self.data_start, self.sb.total_blocks, &used);
        Ok(())
    }

    /// Adds the data blocks mapped by the extent tree at `root` to `used`.
    fn collect_extent_data(&mut self, root: u64, used: &mut Vec<u64>) -> Result<()> {
        let tree = Tree::from_root(root, u64::from(tree_id::EXTENT));
        for (_, item) in btree::range(self, &tree, 0, Key::MAX)? {
            let extent = Extent::decode(&item)?;
            let end = extent
                .physical
                .get()
                .checked_add(extent.length.get())
                .ok_or(Error::CorruptNode)?;
            if extent.physical.get() < self.data_start || end > self.sb.total_blocks {
                return Err(Error::CorruptNode);
            }
            used.extend(extent.physical.get()..end);
        }
        Ok(())
    }

    /// Returns what the intent log recovery did when this store was mounted.
    pub fn recovery(&self) -> Recovery {
        self.recovery
    }

    /// Returns the superblock as of the last checkpoint.
    pub fn superblock(&self) -> &Superblock {
        &self.sb
    }

    /// Returns the handle for the root tree.
    pub(crate) fn root_tree(&self) -> Tree {
        self.root_tree
    }

    /// Returns the free-space allocator.
    pub fn allocator(&self) -> &Allocator {
        &self.allocator
    }

    /// Consumes the store and returns the device, for example to reopen it.
    pub fn into_device(self) -> D {
        self.dev
    }

    /// The underlying device, for checks that read the superblock copies directly.
    pub(crate) fn device_mut(&mut self) -> &mut D {
        &mut self.dev
    }

    /// Returns the handle for tree `tree_id` in `subvolume`, or an empty tree if absent.
    pub fn get_tree(&mut self, tree_id: u32, subvolume: u64) -> Result<Tree> {
        let root = self.root_tree;
        match btree::get(self, &root, root_key(tree_id, subvolume))? {
            None => Ok(Tree::empty(u64::from(tree_id))),
            Some(value) => Ok(Tree::from_root(decode_ptr(&value)?, u64::from(tree_id))),
        }
    }

    /// Records `tree` as the root of tree `tree_id` in `subvolume` within the root tree.
    ///
    /// An empty tree removes its entry. The change is in memory until [`BlockStore::sync`]
    /// or [`BlockStore::commit`].
    pub fn put_tree(&mut self, tree_id: u32, subvolume: u64, tree: &Tree) -> Result<()> {
        // Every change to a subvolume's extent tree passes through here, so this is where
        // its cached lookups stop being valid.
        if tree_id == tree_id::EXTENT {
            self.extent_cache.forget_subvolume(subvolume);
        }
        let key = root_key(tree_id, subvolume);
        let mut root = self.root_tree;
        if tree.is_empty() {
            btree::delete(self, &mut root, key)?;
        } else {
            btree::insert(self, &mut root, key, &tree.root.to_le_bytes())?;
        }
        self.root_tree = root;
        Ok(())
    }

    /// Makes the current state crash-safe by writing it to the intent log.
    ///
    /// Appends the node images written since the last checkpoint, then a commit record,
    /// then flushes. If the log lacks room, this checkpoints instead. Does nothing when
    /// nothing has changed.
    pub fn sync(&mut self) -> Result<()> {
        self.flush_checksums()?;
        if self.dirty.is_empty() && self.root_tree.root == self.synced_root {
            return Ok(());
        }
        let commit_len = intent_log::record_len(8) as u64;
        let needed: u64 = self
            .dirty
            .iter()
            .map(|(_, image)| intent_log::record_len(image.len()) as u64)
            .sum::<u64>()
            + commit_len;
        if !self.log.has_room(needed) {
            return self.commit();
        }

        let seq = self.log.allocate_seq();
        let dirty = core::mem::take(&mut self.dirty);
        for (ptr, image) in &dirty {
            self.log.append_node(&mut self.dev, seq, *ptr, image)?;
        }
        self.log.append_commit(
            &mut self.dev,
            seq,
            self.root_tree.root,
            self.sb.transaction_seq,
        )?;
        self.dev.flush()?;
        self.synced_root = self.root_tree.root;
        Ok(())
    }

    /// Grows the filesystem to `total_blocks` blocks. The device must already be that large,
    /// and the new blocks are free from the next checkpoint. Shrinking is not supported.
    /// Call [`BlockStore::commit`] to make the new size durable.
    pub fn grow(&mut self, total_blocks: u64) -> Result<()> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        if total_blocks < self.sb.total_blocks {
            return Err(Error::Unsupported);
        }
        let bs = u64::from(self.sb.block_size);
        if total_blocks > self.dev.size_bytes() / bs {
            return Err(Error::DeviceTooSmall);
        }
        let old = self.sb.total_blocks;
        self.allocator.free(old, total_blocks - old)?;
        self.sb.total_blocks = total_blocks;
        Ok(())
    }

    /// The extent lookup cache. Used by [`extent::lookup`].
    pub(crate) fn extent_cache(&mut self) -> &mut extent::LookupCache {
        &mut self.extent_cache
    }

    /// Hits and misses of the extent lookup cache since the store was opened.
    pub fn extent_cache_stats(&self) -> (u64, u64) {
        self.extent_cache.stats()
    }

    /// Sets how many blocks the read cache holds. Zero turns caching off.
    pub fn set_cache_capacity(&mut self, blocks: usize) {
        self.cache = BlockCache::new(blocks);
    }

    /// Lookup counts of the read cache since the store was opened.
    pub fn cache_stats(&self) -> CacheStats {
        self.cache.stats()
    }

    /// Marks this store read-only. Every later write fails with [`Error::ReadOnly`]. Used
    /// when a read-only subvolume is mounted.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Whether this store refuses writes (see [`BlockStore::set_read_only`]).
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Checkpoints the state: flushes nodes, writes the superblock, releases the blocks that
    /// the new root no longer reaches, and resets the intent log.
    ///
    /// A block is released when it is reachable from the checkpointed root or was allocated
    /// since the last checkpoint, and is not reachable from the new root (SPEC.md B34). This
    /// releases nodes replaced within one transaction too, which no root refers to.
    pub fn commit(&mut self) -> Result<()> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        self.flush_checksums()?;
        self.dev.flush()?;
        let old_root = self.sb.root_tree_ptr;
        let new_root = self.root_tree.root;
        let released = self.released_blocks(old_root, new_root)?;

        self.sb.root_tree_ptr = new_root;
        write_superblock(&mut self.dev, &mut self.sb)?;
        for ptr in released {
            self.allocator.free(ptr, 1)?;
        }
        self.allocated.clear();
        self.dirty.clear();
        self.synced_root = new_root;
        self.log.reset(&mut self.dev)
    }

    /// Blocks that a checkpoint from `old_root` to `new_root` releases, in ascending order.
    fn released_blocks(&mut self, old_root: u64, new_root: u64) -> Result<Vec<u64>> {
        if old_root == new_root && self.allocated.is_empty() {
            return Ok(Vec::new());
        }
        let reachable_now = refcount::reachable_blocks(self, new_root)?;
        let mut candidates = refcount::reachable_blocks(self, old_root)?;
        candidates.extend(self.allocated.iter().copied());
        Ok(candidates
            .into_iter()
            .filter(|ptr| !reachable_now.contains(ptr))
            .collect())
    }

    /// Allocates one block for file data.
    ///
    /// Data blocks are not logged. Call [`BlockStore::flush_device`] before
    /// [`BlockStore::sync`] so the data is durable when the mapping that points at it is.
    pub fn alloc_data_block(&mut self) -> Result<PhysBlock> {
        self.alloc_data_block_near(None)
    }

    /// Allocates one block for file data, preferring block `hint` so that a run of file blocks
    /// stays consecutive. Falls back to first fit when `hint` is absent or in use.
    pub fn alloc_data_block_near(&mut self, hint: Option<PhysBlock>) -> Result<PhysBlock> {
        let ptr = match hint.filter(|block| self.allocator.take(block.get())) {
            Some(block) => block.get(),
            None => self.allocator.alloc(1)?,
        };
        self.allocated.push(ptr);
        Ok(PhysBlock::from_raw(ptr))
    }

    /// Allocates `count` consecutive blocks for file data and returns the first. Returns
    /// [`Error::NoSpace`] if no free run is that long. Defragmentation uses this to place a
    /// whole file in one run. Blocks in the run are released like any other allocation if the
    /// caller never maps them.
    pub fn alloc_data_run(&mut self, count: u64) -> Result<PhysBlock> {
        let start = self.allocator.alloc(count)?;
        self.allocated.extend(start..start + count);
        Ok(PhysBlock::from_raw(start))
    }

    /// Checks that `raw` is a data block and returns it as a [`PhysBlock`]. Returns
    /// [`Error::InvalidPointer`] for a block in the metadata area or past the device.
    pub fn phys(&self, raw: u64) -> Result<PhysBlock> {
        self.check_node_ptr(raw)?;
        Ok(PhysBlock::from_raw(raw))
    }

    /// Writes one block of file data at `ptr`, which must come from
    /// [`BlockStore::alloc_data_block`], and records its checksum in the checksum tree.
    pub fn write_data_block(&mut self, ptr: PhysBlock, bytes: &[u8]) -> Result<()> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        let raw = ptr.get();
        self.check_node_ptr(raw)?;
        if bytes.len() != self.block_size() {
            return Err(Error::CorruptNode);
        }
        self.cache.remove(raw);
        self.dev.write_at(raw * bytes.len() as u64, bytes)?;
        let checksum = self.data_checksum(bytes)?;
        self.put_data_checksum(raw, &checksum)
    }

    /// Reads one block of file data at `ptr` and verifies it against its checksum.
    ///
    /// A block with no recorded checksum counts as corrupt, because every mapped data
    /// block is written through [`BlockStore::write_data_block`].
    pub fn read_data_block(&mut self, ptr: PhysBlock) -> Result<Vec<u8>> {
        let bytes = NodeStore::read_block(self, ptr.get())?;
        let expected = self
            .get_data_checksum(ptr.get())?
            .ok_or(Error::ChecksumMismatch)?;
        if expected == self.data_checksum(&bytes)? {
            Ok(bytes)
        } else {
            Err(Error::ChecksumMismatch)
        }
    }

    /// Removes the checksum of data block `ptr`, so the checksum tree never holds entries for
    /// blocks that are not in use.
    ///
    /// The block itself returns to the free pool at the next checkpoint, once no reachable
    /// tree refers to it. Call this after the extent that mapped the block has been replaced
    /// or removed.
    pub fn free_data_block(&mut self, ptr: PhysBlock) -> Result<()> {
        self.pending_checksums.insert(ptr.get(), None);
        Ok(())
    }

    /// Applies the pending data checksum changes to the checksum tree, as one batch: a leaf is
    /// rewritten once however many of its entries changed. Called before every checkpoint and
    /// sync, and before the checksum tree is read as a whole.
    pub fn flush_checksums(&mut self) -> Result<()> {
        if self.pending_checksums.is_empty() {
            return Ok(());
        }
        // The changes stay pending until the tree has them, so a failure part-way loses none.
        let changes: Vec<(u64, Option<Vec<u8>>)> = self
            .pending_checksums
            .iter()
            .map(|(ptr, change)| (*ptr, change.clone()))
            .collect();
        let mut tree = self.get_tree(tree_id::CHECKSUM, 0)?;
        for (ptr, change) in changes {
            match change {
                Some(checksum) => btree::insert(self, &mut tree, Key::from(ptr), &checksum)?,
                None => {
                    btree::delete(self, &mut tree, Key::from(ptr))?;
                }
            }
        }
        self.put_tree(tree_id::CHECKSUM, 0, &tree)?;
        self.pending_checksums.clear();
        Ok(())
    }

    /// Number of data checksum changes waiting for [`BlockStore::flush_checksums`].
    pub fn pending_checksum_count(&self) -> usize {
        self.pending_checksums.len()
    }

    /// Checksum of a data block, truncated to the width stored in the checksum tree.
    fn data_checksum(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        let field = self.sb.checksum_algorithm.checksum_field(bytes)?;
        let width = match self.sb.checksum_algorithm {
            ChecksumAlgorithm::Crc32c => 4,
            ChecksumAlgorithm::Sha256 => 32,
        };
        Ok(field[..width].to_vec())
    }

    fn get_data_checksum(&mut self, ptr: u64) -> Result<Option<Vec<u8>>> {
        match self.pending_checksums.get(&ptr) {
            Some(change) => Ok(change.clone()),
            None => {
                let tree = self.get_tree(tree_id::CHECKSUM, 0)?;
                btree::get(self, &tree, Key::from(ptr))
            }
        }
    }

    fn put_data_checksum(&mut self, ptr: u64, checksum: &[u8]) -> Result<()> {
        self.pending_checksums.insert(ptr, Some(checksum.to_vec()));
        Ok(())
    }

    /// Flushes the device, making previously written data durable.
    pub fn flush_device(&mut self) -> Result<()> {
        self.dev.flush()
    }

    /// Byte offset just past the last intent-log record.
    #[cfg(test)]
    pub(crate) fn log_end_offset(&self) -> u64 {
        self.log.end_offset()
    }

    fn check_node_ptr(&self, ptr: u64) -> Result<()> {
        if ptr < self.data_start || ptr >= self.sb.total_blocks {
            Err(Error::InvalidPointer)
        } else {
            Ok(())
        }
    }
}

impl<D: BlockDevice> NodeStore for BlockStore<D> {
    fn block_size(&self) -> usize {
        self.sb.block_size as usize
    }

    fn checksum_algorithm(&self) -> ChecksumAlgorithm {
        self.sb.checksum_algorithm
    }

    fn write_seq(&self) -> u64 {
        self.sb.transaction_seq.saturating_add(1)
    }

    fn read_block(&mut self, ptr: u64) -> Result<Vec<u8>> {
        self.check_node_ptr(ptr)?;
        if let Some(bytes) = self.cache.get(ptr) {
            return Ok(bytes);
        }
        let block_size = self.block_size();
        let mut buf = alloc::vec![0u8; block_size];
        self.dev.read_at(ptr * block_size as u64, &mut buf)?;
        self.cache.insert(ptr, &buf);
        Ok(buf)
    }

    fn write_new_block(&mut self, bytes: &[u8]) -> Result<u64> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        debug_assert_eq!(bytes.len(), self.block_size());
        let ptr = self.allocator.alloc_high(1)?;
        self.cache.remove(ptr);
        self.allocated.push(ptr);
        self.dev.write_at(ptr * bytes.len() as u64, bytes)?;
        self.dirty.push((ptr, bytes.to_vec()));
        Ok(ptr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MemDevice;
    use crate::btree::{delete, get, insert};
    use crate::mkfs::{FormatOptions, format};

    fn fresh_device(log_blocks: u32) -> MemDevice {
        let mut dev = MemDevice::new(256 * 1024);
        format(
            &mut dev,
            &FormatOptions {
                block_size: 512,
                uuid: [3; 16],
                dir_hash_key: [4; 16],
                creation_time: 0,
                log_blocks,
            },
        )
        .unwrap();
        dev
    }

    fn value(k: u64) -> Vec<u8> {
        alloc::vec![k as u8; 20]
    }

    #[test]
    fn repeated_insert_delete_commits_do_not_leak_blocks() {
        let mut store = BlockStore::open(fresh_device(16)).unwrap();
        let baseline = store.allocator().free_blocks();

        for round in 0..20u64 {
            let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
            insert(&mut store, &mut tree, Key::from(round), &[round as u8; 30]).unwrap();
            store.put_tree(tree_id::INODE, 1, &tree).unwrap();
            store.commit().unwrap();

            let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
            assert!(delete(&mut store, &mut tree, Key::from(round)).unwrap());
            store.put_tree(tree_id::INODE, 1, &tree).unwrap();
            store.commit().unwrap();
        }
        assert_eq!(store.allocator().free_blocks(), baseline);
    }

    #[test]
    fn synced_changes_survive_a_crash_by_replay() {
        let mut store = BlockStore::open(fresh_device(16)).unwrap();
        let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
        for k in 0..10u64 {
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
        }
        store.put_tree(tree_id::INODE, 1, &tree).unwrap();
        store.sync().unwrap();

        // Crash: the superblock still points at the empty root.
        let mut store = BlockStore::open(store.into_device()).unwrap();
        let tree = store.get_tree(tree_id::INODE, 1).unwrap();
        for k in 0..10u64 {
            assert_eq!(
                get(&mut store, &tree, Key::from(k)).unwrap(),
                Some(value(k))
            );
        }
    }

    #[test]
    fn unsynced_changes_are_lost_on_crash() {
        let mut store = BlockStore::open(fresh_device(16)).unwrap();
        let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
        insert(&mut store, &mut tree, 1, &value(1)).unwrap();
        store.put_tree(tree_id::INODE, 1, &tree).unwrap();

        let mut store = BlockStore::open(store.into_device()).unwrap();
        assert!(store.get_tree(tree_id::INODE, 1).unwrap().is_empty());
    }

    #[test]
    fn a_torn_commit_record_discards_its_transaction() {
        let mut store = BlockStore::open(fresh_device(16)).unwrap();
        let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
        insert(&mut store, &mut tree, 1, &value(1)).unwrap();
        store.put_tree(tree_id::INODE, 1, &tree).unwrap();
        store.sync().unwrap();

        // Damage the last byte of the commit record.
        let end = store.log_end_offset();
        let mut dev = store.into_device();
        dev.write_at(end - 1, &[0xFF]).unwrap();

        let mut store = BlockStore::open(dev).unwrap();
        assert!(store.get_tree(tree_id::INODE, 1).unwrap().is_empty());
    }

    #[test]
    fn checkpointed_state_is_not_replayed_over_later_changes() {
        let mut store = BlockStore::open(fresh_device(16)).unwrap();
        let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
        for k in 0..5u64 {
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
        }
        store.put_tree(tree_id::INODE, 1, &tree).unwrap();
        store.sync().unwrap();
        store.commit().unwrap();

        for k in 5..8u64 {
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
        }
        store.put_tree(tree_id::INODE, 1, &tree).unwrap();
        store.sync().unwrap();

        let mut store = BlockStore::open(store.into_device()).unwrap();
        let tree = store.get_tree(tree_id::INODE, 1).unwrap();
        for k in 0..8u64 {
            assert_eq!(
                get(&mut store, &tree, Key::from(k)).unwrap(),
                Some(value(k))
            );
        }
    }

    #[test]
    fn full_log_checkpoints_and_stays_consistent() {
        // A 4-block log holds only a few node records, so most syncs checkpoint.
        let mut store = BlockStore::open(fresh_device(4)).unwrap();
        let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
        for k in 0..30u64 {
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
            store.put_tree(tree_id::INODE, 1, &tree).unwrap();
            store.sync().unwrap();
        }

        let mut store = BlockStore::open(store.into_device()).unwrap();
        let tree = store.get_tree(tree_id::INODE, 1).unwrap();
        for k in 0..30u64 {
            assert_eq!(
                get(&mut store, &tree, Key::from(k)).unwrap(),
                Some(value(k))
            );
        }
    }

    #[test]
    fn damaged_log_header_is_discarded_without_failing_mount() {
        let mut store = BlockStore::open(fresh_device(16)).unwrap();
        let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
        insert(&mut store, &mut tree, 1, &value(1)).unwrap();
        store.put_tree(tree_id::INODE, 1, &tree).unwrap();
        store.sync().unwrap();

        let log_offset = store.superblock().intent_log_ptr * 512;
        let mut dev = store.into_device();
        dev.write_at(log_offset, &[0u8; 8]).unwrap();

        let mut store = BlockStore::open(dev).unwrap();
        assert!(store.get_tree(tree_id::INODE, 1).unwrap().is_empty());
    }

    #[test]
    fn no_leak_across_commit_cycles_with_intent_log() {
        let mut store = BlockStore::open(fresh_device(16)).unwrap();
        let baseline = store.allocator().free_blocks();
        for round in 0..10u64 {
            let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
            insert(&mut store, &mut tree, Key::from(round), &value(round)).unwrap();
            store.put_tree(tree_id::INODE, 1, &tree).unwrap();
            store.sync().unwrap();
            store.commit().unwrap();

            let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
            delete(&mut store, &mut tree, Key::from(round)).unwrap();
            store.put_tree(tree_id::INODE, 1, &tree).unwrap();
            store.commit().unwrap();
        }
        assert_eq!(store.allocator().free_blocks(), baseline);
    }

    /// Asserts that every block the allocator counts as used is reachable from the
    /// checkpointed root. This catches blocks that no root refers to (SPEC.md B34).
    fn assert_no_orphans(store: &mut BlockStore<MemDevice>) {
        let root = store.superblock().root_tree_ptr;
        let reachable = refcount::reachable_blocks(store, root).unwrap();
        let managed = store.superblock().total_blocks - store.data_start;
        assert_eq!(
            managed - store.allocator().free_blocks(),
            reachable.len() as u64
        );
    }

    #[test]
    fn rewrites_within_one_transaction_leave_no_orphans() {
        let mut store = BlockStore::open(fresh_device(16)).unwrap();
        let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
        // Each insert path-copies the tree, so nodes made earlier in this transaction are
        // replaced before any checkpoint. No committed root ever refers to them.
        for k in 0..40u64 {
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
            store.put_tree(tree_id::INODE, 1, &tree).unwrap();
        }
        store.commit().unwrap();
        assert_no_orphans(&mut store);

        let mut tree = store.get_tree(tree_id::INODE, 1).unwrap();
        for k in 0..40u64 {
            assert!(delete(&mut store, &mut tree, Key::from(k)).unwrap());
            store.put_tree(tree_id::INODE, 1, &tree).unwrap();
        }
        store.commit().unwrap();
        assert_no_orphans(&mut store);
        assert!(store.get_tree(tree_id::INODE, 1).unwrap().is_empty());
    }

    #[test]
    fn repeated_reads_are_served_from_the_cache_and_writes_invalidate_it() {
        let mut store = BlockStore::open(fresh_device(16)).unwrap();
        let ptr = store.alloc_data_block().unwrap();
        store.write_data_block(ptr, &[7u8; 512]).unwrap();

        let before = store.cache_stats();
        assert_eq!(store.read_data_block(ptr).unwrap(), [7u8; 512]);
        assert_eq!(store.read_data_block(ptr).unwrap(), [7u8; 512]);
        // The second read's block is cached. Its checksum comes from the pending map, not the
        // tree, so the tree's nodes are not read at all.
        assert!(store.cache_stats().hits > before.hits);

        store.write_data_block(ptr, &[8u8; 512]).unwrap();
        assert_eq!(
            store.read_data_block(ptr).unwrap(),
            [8u8; 512],
            "no stale bytes"
        );

        store.set_cache_capacity(0);
        let before = store.cache_stats();
        store.read_data_block(ptr).unwrap();
        assert_eq!(store.cache_stats().hits, before.hits, "caching is off");
    }

    #[test]
    fn root_key_orders_by_tree_then_subvolume() {
        assert!(root_key(1, u64::MAX) < root_key(2, 0));
        assert!(root_key(2, 1) < root_key(2, 2));
    }

    #[test]
    fn first_data_block_skips_both_superblock_copies() {
        assert_eq!(first_data_block(512), 16);
        assert_eq!(first_data_block(4096), 2);
        assert_eq!(first_data_block(65536), 1);
    }

    #[test]
    fn data_checksum_detects_damage_and_is_removed_with_the_block() {
        let mut store = BlockStore::open(fresh_device(16)).unwrap();
        let ptr = store.alloc_data_block().unwrap();
        store.write_data_block(ptr, &[7u8; 512]).unwrap();
        assert_eq!(store.read_data_block(ptr).unwrap(), [7u8; 512]);
        store.commit().unwrap();

        // Damage the block behind the store's back, then remount.
        let mut dev = store.into_device();
        dev.write_at(ptr.get() * 512 + 5, &[0xEE]).unwrap();
        let mut store = BlockStore::open(dev).unwrap();
        assert_eq!(store.read_data_block(ptr), Err(Error::ChecksumMismatch));

        // Freeing the block removes its checksum entry.
        store.free_data_block(ptr).unwrap();
        assert_eq!(store.get_data_checksum(ptr.get()).unwrap(), None);
    }
}
