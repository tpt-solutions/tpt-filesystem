// SPDX-License-Identifier: MIT OR Apache-2.0
//! Generic copy-on-write B-tree (SPEC.md sections 4 and 5, Appendix B2 and B9).
//!
//! Keys are `u128`. Tuple keys are packed high-to-low so integer order equals
//! lexicographic tuple order. Values are opaque byte strings. A modification writes
//! new nodes along the changed path and frees the old ones through the [`NodeStore`].
//! The store defers reuse of freed nodes until commit.
//!
//! Deletion joins an underfull node with a sibling: the two become one node when they fit,
//! and otherwise are split again so both are about half full. Joining rebalances across parent
//! boundaries as well. Depth stays uniform and keys stay sorted.

use alloc::vec::Vec;

use crate::checksum::ChecksumAlgorithm;
use crate::error::{Error, Result};
use crate::layout::{self as l, get_u32, get_u64, put_u32, put_u64};

/// B-tree key. Tuple keys are packed into the integer, high field first.
pub type Key = u128;

const HEADER: usize = l::BT_KEYS_START;
const FOOTER: usize = 8;
const LEAF_ENTRY_OVERHEAD: usize = 16 + 4;
const INTERNAL_ENTRY: usize = 16 + 8;

/// Split result: the separator key and the new right-hand node.
type Split = Option<(Key, u64)>;

/// A decoded tree node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    /// Leaf node holding sorted `(key, value)` items.
    Leaf(Vec<(Key, Vec<u8>)>),
    /// Internal node holding sorted `(minimum key, child block)` entries.
    Internal(Vec<(Key, u64)>),
}

/// Per-node metadata stored in the node header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeMeta {
    /// Tree identifier (SPEC.md section 4).
    pub tree_type: u64,
    /// Transaction that wrote the node.
    pub transaction_seq: u64,
}

/// Block-level storage used by the tree code.
pub trait NodeStore {
    /// Size of one node block in bytes.
    fn block_size(&self) -> usize;
    /// Checksum algorithm applied to nodes.
    fn checksum_algorithm(&self) -> ChecksumAlgorithm;
    /// Sequence number stamped on nodes written by the current transaction.
    fn write_seq(&self) -> u64;
    /// Reads and returns the raw bytes of block `ptr`.
    fn read_block(&mut self, ptr: u64) -> Result<Vec<u8>>;
    /// Allocates a new block, writes `bytes` to it, and returns its number.
    ///
    /// Blocks that stop being referenced are not reported. The store finds them at commit
    /// by comparing reachable blocks (SPEC.md Appendix B34).
    fn write_new_block(&mut self, bytes: &[u8]) -> Result<u64>;
}

/// A handle to one tree: its root block (0 = empty) and tree type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tree {
    /// Root block, or 0 for an empty tree.
    pub root: u64,
    /// Tree identifier written into every node.
    pub tree_type: u64,
}

impl Tree {
    /// Returns an empty tree of the given type.
    pub fn empty(tree_type: u64) -> Self {
        Self { root: 0, tree_type }
    }

    /// Returns a handle to an existing tree rooted at `root`.
    pub fn from_root(root: u64, tree_type: u64) -> Self {
        Self { root, tree_type }
    }

    /// Returns true if the tree has no nodes.
    pub fn is_empty(&self) -> bool {
        self.root == 0
    }
}

/// Largest value that fits in a leaf. Three such items always fit in one node,
/// which guarantees that a split produces two nodes that each fit.
pub fn max_value_len(block_size: usize) -> usize {
    ((block_size - HEADER - FOOTER) / 3).saturating_sub(LEAF_ENTRY_OVERHEAD)
}

fn node_len(node: &Node) -> usize {
    HEADER
        + FOOTER
        + match node {
            Node::Leaf(items) => items
                .iter()
                .map(|(_, v)| LEAF_ENTRY_OVERHEAD + v.len())
                .sum(),
            Node::Internal(children) => children.len() * INTERNAL_ENTRY,
        }
}

/// Serializes `node` into a block of `block_size` bytes, including its checksum.
pub fn encode(
    node: &Node,
    meta: NodeMeta,
    block_size: usize,
    alg: ChecksumAlgorithm,
) -> Result<Vec<u8>> {
    if node_len(node) > block_size {
        return Err(Error::NodeTooLarge);
    }
    let mut buf = alloc::vec![0u8; block_size];
    put_u64(&mut buf, 0, l::BTREE_MAGIC);
    let (level, count) = match node {
        Node::Leaf(items) => (0, items.len()),
        Node::Internal(children) => (1, children.len()),
    };
    put_u32(&mut buf, l::BT_LEVEL, level);
    put_u32(&mut buf, l::BT_NUM_KEYS, count as u32);
    put_u64(&mut buf, l::BT_TRANSACTION_SEQ, meta.transaction_seq);
    put_u64(&mut buf, l::BT_TREE_TYPE, meta.tree_type);

    let mut off = HEADER;
    match node {
        Node::Leaf(items) => {
            for (key, value) in items {
                buf[off..off + 16].copy_from_slice(&key.to_le_bytes());
                off += 16;
                put_u32(&mut buf, off, value.len() as u32);
                off += 4;
                buf[off..off + value.len()].copy_from_slice(value);
                off += value.len();
            }
        }
        Node::Internal(children) => {
            for (key, child) in children {
                buf[off..off + 16].copy_from_slice(&key.to_le_bytes());
                off += 16;
                put_u64(&mut buf, off, *child);
                off += 8;
            }
        }
    }

    put_u64(&mut buf, block_size - FOOTER, l::BTREE_FOOTER_MAGIC);
    let checksum = alg.checksum_field(&buf)?;
    buf[l::BT_CHECKSUM..l::BT_CHECKSUM + 32].copy_from_slice(&checksum);
    Ok(buf)
}

/// Parses and verifies one node block.
///
/// Checks the magics, the checksum, and the entry bounds. Any failure returns an error;
/// no partially decoded node is returned.
pub fn decode(buf: &[u8], alg: ChecksumAlgorithm) -> Result<(Node, NodeMeta)> {
    let len = buf.len();
    if len < HEADER + FOOTER {
        return Err(Error::CorruptNode);
    }
    if get_u64(buf, 0) != l::BTREE_MAGIC {
        return Err(Error::BadMagic);
    }
    if get_u64(buf, len - FOOTER) != l::BTREE_FOOTER_MAGIC {
        return Err(Error::CorruptNode);
    }

    let mut stored = [0u8; 32];
    stored.copy_from_slice(&buf[l::BT_CHECKSUM..l::BT_CHECKSUM + 32]);
    let mut zeroed = buf.to_vec();
    zeroed[l::BT_CHECKSUM..l::BT_CHECKSUM + 32].fill(0);
    alg.verify(&zeroed, &stored)?;

    let level = get_u32(buf, l::BT_LEVEL);
    let count = get_u32(buf, l::BT_NUM_KEYS) as usize;
    let meta = NodeMeta {
        tree_type: get_u64(buf, l::BT_TREE_TYPE),
        transaction_seq: get_u64(buf, l::BT_TRANSACTION_SEQ),
    };

    let body = &buf[HEADER..len - FOOTER];
    let mut off = 0usize;
    let node = if level == 0 {
        let mut items = Vec::new();
        for _ in 0..count {
            let key = read_key(body, off)?;
            off += 16;
            let vlen = read_u32_at(body, off)? as usize;
            off += 4;
            let value = body
                .get(off..off + vlen)
                .ok_or(Error::CorruptNode)?
                .to_vec();
            off += vlen;
            items.push((key, value));
        }
        Node::Leaf(items)
    } else {
        let mut children = Vec::new();
        for _ in 0..count {
            let key = read_key(body, off)?;
            off += 16;
            let child = read_u64_at(body, off)?;
            off += 8;
            children.push((key, child));
        }
        Node::Internal(children)
    };
    Ok((node, meta))
}

fn read_key(body: &[u8], off: usize) -> Result<Key> {
    let bytes: [u8; 16] = body
        .get(off..off + 16)
        .ok_or(Error::CorruptNode)?
        .try_into()
        .map_err(|_| Error::CorruptNode)?;
    Ok(Key::from_le_bytes(bytes))
}

fn read_u32_at(body: &[u8], off: usize) -> Result<u32> {
    let bytes: [u8; 4] = body
        .get(off..off + 4)
        .ok_or(Error::CorruptNode)?
        .try_into()
        .map_err(|_| Error::CorruptNode)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64_at(body: &[u8], off: usize) -> Result<u64> {
    let bytes: [u8; 8] = body
        .get(off..off + 8)
        .ok_or(Error::CorruptNode)?
        .try_into()
        .map_err(|_| Error::CorruptNode)?;
    Ok(u64::from_le_bytes(bytes))
}

fn read_node<S: NodeStore>(store: &mut S, ptr: u64) -> Result<(Node, NodeMeta)> {
    let bytes = store.read_block(ptr)?;
    decode(&bytes, store.checksum_algorithm())
}

fn write_node<S: NodeStore>(store: &mut S, tree: &Tree, node: &Node) -> Result<u64> {
    let meta = NodeMeta {
        tree_type: tree.tree_type,
        transaction_seq: store.write_seq(),
    };
    let bytes = encode(node, meta, store.block_size(), store.checksum_algorithm())?;
    store.write_new_block(&bytes)
}

/// Index of the child whose range contains `key`. Keys below the first entry map to 0.
fn child_index(children: &[(Key, u64)], key: Key) -> usize {
    children
        .partition_point(|(k, _)| *k <= key)
        .saturating_sub(1)
}

/// Chooses the split point so both halves hold roughly equal bytes.
///
/// Always returns an index in `1..sizes.len()`, so both halves are non-empty.
fn byte_split(sizes: &[usize]) -> usize {
    let total: usize = sizes.iter().sum();
    let mut acc = 0;
    let mut i = 0;
    while i + 1 < sizes.len() && acc * 2 < total {
        acc += sizes[i];
        i += 1;
    }
    i.max(1)
}

/// Looks up `key` in `tree`.
pub fn get<S: NodeStore>(store: &mut S, tree: &Tree, key: Key) -> Result<Option<Vec<u8>>> {
    if tree.is_empty() {
        return Ok(None);
    }
    let mut ptr = tree.root;
    loop {
        let (node, _) = read_node(store, ptr)?;
        match node {
            Node::Leaf(items) => {
                return Ok(items
                    .binary_search_by_key(&key, |(k, _)| *k)
                    .ok()
                    .map(|i| items[i].1.clone()));
            }
            Node::Internal(children) => ptr = children[child_index(&children, key)].1,
        }
    }
}

/// Inserts `key` with `value`, or replaces the value if the key already exists.
///
/// Returns [`Error::ValueTooLarge`] if `value` exceeds [`max_value_len`].
pub fn insert<S: NodeStore>(store: &mut S, tree: &mut Tree, key: Key, value: &[u8]) -> Result<()> {
    insert_unchecked(store, tree, key, value)?;
    debug_assert_invariants(store, tree);
    Ok(())
}

/// Removes `key` from `tree`. Returns `true` if the key was present.
pub fn delete<S: NodeStore>(store: &mut S, tree: &mut Tree, key: Key) -> Result<bool> {
    let removed = delete_unchecked(store, tree, key)?;
    debug_assert_invariants(store, tree);
    Ok(removed)
}

/// Why a whole-tree check failed. Read failures are kept apart from structural violations,
/// so a device error is never reported as a broken tree.
#[derive(Debug)]
enum Violation {
    /// The tree could not be read.
    Read(Error),
    /// A structural rule does not hold; the string names it.
    Structure(&'static str),
}

impl From<Error> for Violation {
    fn from(err: Error) -> Self {
        Violation::Read(err)
    }
}

/// Walks the whole tree and checks its structure.
///
/// Checked: keys strictly ascend inside every node; no internal node is empty; every leaf is
/// at the same depth; and each child's keys lie in the range its parent gives it: from its
/// separator (for every child but the first, which inherits the parent's lower bound) up to
/// the next separator. Every node is read through its checksum, as in [`get`].
///
/// Returns [`Error::CorruptNode`] for a structural violation, and the read error otherwise.
/// This walks the whole tree, so it costs O(tree size).
pub fn check_invariants<S: NodeStore>(store: &mut S, tree: &Tree) -> Result<()> {
    match walk_invariants(store, tree) {
        Ok(()) => Ok(()),
        Err(Violation::Read(err)) => Err(err),
        Err(Violation::Structure(_)) => Err(Error::CorruptNode),
    }
}

fn walk_invariants<S: NodeStore>(
    store: &mut S,
    tree: &Tree,
) -> core::result::Result<(), Violation> {
    if tree.is_empty() {
        return Ok(());
    }
    let mut leaf_depth = None;
    check_node(store, tree.root, 0, None, None, &mut leaf_depth)
}

fn check_node<S: NodeStore>(
    store: &mut S,
    ptr: u64,
    depth: usize,
    lo: Option<Key>,
    hi: Option<Key>,
    leaf_depth: &mut Option<usize>,
) -> core::result::Result<(), Violation> {
    let (node, _) = read_node(store, ptr)?;
    let in_range = |k: Key| lo.is_none_or(|l| k >= l) && hi.is_none_or(|h| k < h);
    match node {
        Node::Leaf(items) => {
            if items.is_empty() {
                return Err(Violation::Structure("empty leaf"));
            }
            match leaf_depth {
                Some(d) if *d != depth => {
                    return Err(Violation::Structure("leaves differ in depth"));
                }
                _ => *leaf_depth = Some(depth),
            }
            if items.windows(2).any(|w| w[0].0 >= w[1].0) {
                return Err(Violation::Structure("leaf keys are not strictly ascending"));
            }
            if items.iter().any(|(k, _)| !in_range(*k)) {
                return Err(Violation::Structure("leaf key outside its parent's range"));
            }
            Ok(())
        }
        Node::Internal(children) => {
            if children.is_empty() {
                return Err(Violation::Structure("internal node with no children"));
            }
            if children.windows(2).any(|w| w[0].0 >= w[1].0) {
                return Err(Violation::Structure(
                    "separators are not strictly ascending",
                ));
            }
            for (i, &(sep, child)) in children.iter().enumerate() {
                let child_lo = if i == 0 { lo } else { Some(sep) };
                let child_hi = children.get(i + 1).map(|c| c.0).or(hi);
                check_node(store, child, depth + 1, child_lo, child_hi, leaf_depth)?;
            }
            Ok(())
        }
    }
}

/// Debug builds check the whole tree after every mutation. Only a structural violation
/// panics. A read failure, such as an injected I/O error or a damaged node, is not a broken
/// tree and is ignored here; the operation's own result already reports it.
#[cfg(debug_assertions)]
fn debug_assert_invariants<S: NodeStore>(store: &mut S, tree: &Tree) {
    if let Err(Violation::Structure(what)) = walk_invariants(store, tree) {
        panic!("B-tree invariant violated: {what} (root {})", tree.root);
    }
}

#[cfg(not(debug_assertions))]
fn debug_assert_invariants<S: NodeStore>(_store: &mut S, _tree: &Tree) {}

fn insert_unchecked<S: NodeStore>(
    store: &mut S,
    tree: &mut Tree,
    key: Key,
    value: &[u8],
) -> Result<()> {
    if value.len() > max_value_len(store.block_size()) {
        return Err(Error::ValueTooLarge);
    }
    if tree.is_empty() {
        let node = Node::Leaf(alloc::vec![(key, value.to_vec())]);
        tree.root = write_node(store, tree, &node)?;
        return Ok(());
    }
    let (new_root, split) = insert_rec(store, tree, tree.root, key, value)?;
    tree.root = match split {
        None => new_root,
        Some((sep, right)) => {
            let node = Node::Internal(alloc::vec![(0, new_root), (sep, right)]);
            write_node(store, tree, &node)?
        }
    };
    Ok(())
}

fn insert_rec<S: NodeStore>(
    store: &mut S,
    tree: &Tree,
    ptr: u64,
    key: Key,
    value: &[u8],
) -> Result<(u64, Split)> {
    let (node, _) = read_node(store, ptr)?;
    match node {
        Node::Leaf(mut items) => {
            match items.binary_search_by_key(&key, |(k, _)| *k) {
                Ok(i) => items[i].1 = value.to_vec(),
                Err(i) => items.insert(i, (key, value.to_vec())),
            }
            finish_leaf(store, tree, items)
        }
        Node::Internal(mut children) => {
            let idx = child_index(&children, key);
            let (new_child, split) = insert_rec(store, tree, children[idx].1, key, value)?;
            children[idx].1 = new_child;
            if let Some((sep, right)) = split {
                children.insert(idx + 1, (sep, right));
            }
            finish_internal(store, tree, children)
        }
    }
}

fn finish_leaf<S: NodeStore>(
    store: &mut S,
    tree: &Tree,
    mut items: Vec<(Key, Vec<u8>)>,
) -> Result<(u64, Split)> {
    let block_size = store.block_size();
    let len: usize = HEADER
        + FOOTER
        + items
            .iter()
            .map(|(_, v)| LEAF_ENTRY_OVERHEAD + v.len())
            .sum::<usize>();
    if len <= block_size {
        let new = write_node(store, tree, &Node::Leaf(items))?;
        return Ok((new, None));
    }
    let sizes: Vec<usize> = items
        .iter()
        .map(|(_, v)| LEAF_ENTRY_OVERHEAD + v.len())
        .collect();
    let mid = byte_split(&sizes);
    let right = items.split_off(mid);
    let sep = right[0].0;
    let left_ptr = write_node(store, tree, &Node::Leaf(items))?;
    let right_ptr = write_node(store, tree, &Node::Leaf(right))?;
    Ok((left_ptr, Some((sep, right_ptr))))
}

fn finish_internal<S: NodeStore>(
    store: &mut S,
    tree: &Tree,
    mut children: Vec<(Key, u64)>,
) -> Result<(u64, Split)> {
    let block_size = store.block_size();
    if HEADER + FOOTER + children.len() * INTERNAL_ENTRY <= block_size {
        let new = write_node(store, tree, &Node::Internal(children))?;
        return Ok((new, None));
    }
    let mid = children.len() / 2;
    let right = children.split_off(mid);
    let sep = right[0].0;
    let left_ptr = write_node(store, tree, &Node::Internal(children))?;
    let right_ptr = write_node(store, tree, &Node::Internal(right))?;
    Ok((left_ptr, Some((sep, right_ptr))))
}

/// Result of deleting from one subtree.
enum Removed {
    NotFound,
    Updated(u64),
    Empty,
}

fn delete_unchecked<S: NodeStore>(store: &mut S, tree: &mut Tree, key: Key) -> Result<bool> {
    if tree.is_empty() {
        return Ok(false);
    }
    match delete_rec(store, tree, tree.root, key)? {
        Removed::NotFound => return Ok(false),
        Removed::Updated(new_root) => tree.root = new_root,
        Removed::Empty => tree.root = 0,
    }
    collapse_root(store, tree)?;
    Ok(true)
}

fn delete_rec<S: NodeStore>(store: &mut S, tree: &Tree, ptr: u64, key: Key) -> Result<Removed> {
    let (node, _) = read_node(store, ptr)?;
    match node {
        Node::Leaf(mut items) => {
            let Ok(i) = items.binary_search_by_key(&key, |(k, _)| *k) else {
                return Ok(Removed::NotFound);
            };
            items.remove(i);
            if items.is_empty() {
                return Ok(Removed::Empty);
            }
            let new = write_node(store, tree, &Node::Leaf(items))?;
            Ok(Removed::Updated(new))
        }
        Node::Internal(mut children) => {
            let idx = child_index(&children, key);
            match delete_rec(store, tree, children[idx].1, key)? {
                Removed::NotFound => Ok(Removed::NotFound),
                Removed::Updated(child) => {
                    children[idx].1 = child;
                    merge_with_sibling(store, tree, &mut children, idx)?;
                    let new = write_node(store, tree, &Node::Internal(children))?;
                    Ok(Removed::Updated(new))
                }
                Removed::Empty => {
                    children.remove(idx);
                    if children.is_empty() {
                        return Ok(Removed::Empty);
                    }
                    let new = write_node(store, tree, &Node::Internal(children))?;
                    Ok(Removed::Updated(new))
                }
            }
        }
    }
}

/// Merges child `idx` with an adjacent sibling when the child is at most half full. The two
/// are joined by [`join_pair`], so they end as one node or as two about half full. Both are at
/// the same level, so depth stays uniform. Nothing is written unless the child is underfull.
fn merge_with_sibling<S: NodeStore>(
    store: &mut S,
    tree: &Tree,
    children: &mut Vec<(Key, u64)>,
    idx: usize,
) -> Result<()> {
    if children.len() < 2 {
        return Ok(());
    }
    if !is_underfull(store, children[idx].1)? {
        return Ok(());
    }
    let left = if idx + 1 < children.len() {
        idx
    } else {
        idx - 1
    };
    let (key, ptr) = children[left];
    let replacement = join_pair(store, tree, key, ptr, children[left + 1].1)?;
    let len = replacement.len();
    children.splice(left..=left + 1, replacement);
    settle_seams(store, tree, children, left, left + len)
}

/// Rechecks the seams around entries `start..end` of `entries`, which were just replaced. A
/// seam is the boundary between two adjacent entries. A seam with an underfull side is joined
/// by [`join_pair`]. This reaches past the replaced entries, because a split can leave a new
/// node that is underfull beside its neighbour outside the join.
fn settle_seams<S: NodeStore>(
    store: &mut S,
    tree: &Tree,
    entries: &mut Vec<(Key, u64)>,
    start: usize,
    end: usize,
) -> Result<()> {
    let mut seam = start.saturating_sub(1);
    let mut end = end;
    while seam < end && seam + 1 < entries.len() {
        if is_underfull(store, entries[seam].1)? || is_underfull(store, entries[seam + 1].1)? {
            let (key, left) = entries[seam];
            let replacement = join_pair(store, tree, key, left, entries[seam + 1].1)?;
            let len = replacement.len();
            entries.splice(seam..=seam + 1, replacement);
            end = end + len - 2;
        }
        seam += 1;
    }
    Ok(())
}

/// Whether a node is at most half full.
fn is_underfull<S: NodeStore>(store: &mut S, ptr: u64) -> Result<bool> {
    let (node, _) = read_node(store, ptr)?;
    Ok(node_len(&node) <= store.block_size() / 2)
}

/// Joins two adjacent nodes at the same level, `left` (whose key in the parent is `left_key`)
/// and `right`, and returns the parent entries that replace them.
///
/// The result is one node when the two fit in one block, and otherwise two nodes split at the
/// byte midpoint, so both stay about half full or more. The entries returned start with
/// `left_key`. The right node's key is its first entry's key.
///
/// Joining two internal nodes concatenates their children. The two children that now meet at
/// the seam may each be underfull while their own parents were not, so they are joined in the
/// same way, one level down. This is how a leaf that is underfull beside a leaf in another
/// parent gets rebalanced.
fn join_pair<S: NodeStore>(
    store: &mut S,
    tree: &Tree,
    left_key: Key,
    left: u64,
    right: u64,
) -> Result<Vec<(Key, u64)>> {
    let block = store.block_size();
    let (a, _) = read_node(store, left)?;
    let (b, _) = read_node(store, right)?;
    let right_key = first_key(&b)?;
    let joined = match (a, b) {
        (Node::Leaf(mut a), Node::Leaf(b)) => {
            a.extend(b);
            Node::Leaf(a)
        }
        (Node::Internal(mut a), Node::Internal(b)) => {
            if a.is_empty() || b.is_empty() {
                return Err(Error::CorruptNode);
            }
            let seam = a.len() - 1;
            a.extend(b);
            let (seam_key, seam_left) = a[seam];
            let seam_right = a[seam + 1].1;
            if is_underfull(store, seam_left)? || is_underfull(store, seam_right)? {
                let replacement = join_pair(store, tree, seam_key, seam_left, seam_right)?;
                let len = replacement.len();
                a.splice(seam..=seam + 1, replacement);
                settle_seams(store, tree, &mut a, seam, seam + len)?;
            }
            Node::Internal(a)
        }
        _ => return Err(Error::CorruptNode),
    };

    if node_len(&joined) <= block {
        return Ok(alloc::vec![(left_key, write_node(store, tree, &joined)?)]);
    }
    match split_to_fit(joined, block) {
        Some((first, second)) => {
            let second_key = first_key(&second)?;
            Ok(alloc::vec![
                (left_key, write_node(store, tree, &first)?),
                (second_key, write_node(store, tree, &second)?),
            ])
        }
        // Only leaves reach here: their entries have no children to rearrange, so the two
        // original nodes are still valid and are kept as they are.
        None => Ok(alloc::vec![(left_key, left), (right_key, right)]),
    }
}

/// The key of a node's first entry.
fn first_key(node: &Node) -> Result<Key> {
    match node {
        Node::Leaf(items) => items.first().map(|(k, _)| *k),
        Node::Internal(entries) => entries.first().map(|(k, _)| *k),
    }
    .ok_or(Error::CorruptNode)
}

/// Splits a node that does not fit in one block into two nodes that both fit, choosing the
/// split that leaves the larger half smallest. Returns `None` when no split of a leaf fits
/// both halves in a block. Internal entries have a fixed size, so an internal node always
/// splits.
fn split_to_fit(node: Node, block: usize) -> Option<(Node, Node)> {
    match node {
        Node::Leaf(mut items) => {
            let sizes: Vec<usize> = items
                .iter()
                .map(|(_, v)| LEAF_ENTRY_OVERHEAD + v.len())
                .collect();
            let total: usize = sizes.iter().sum();
            let mut best: Option<(usize, usize)> = None;
            let mut left = 0;
            for at in 1..sizes.len() {
                left += sizes[at - 1];
                let larger = (HEADER + FOOTER + left).max(HEADER + FOOTER + total - left);
                if best.is_none_or(|(worst, _)| larger < worst) {
                    best = Some((larger, at));
                }
            }
            let (larger, at) = best?;
            if larger > block {
                return None;
            }
            let right = items.split_off(at);
            Some((Node::Leaf(items), Node::Leaf(right)))
        }
        Node::Internal(_) => Some(split_in_half(node)),
    }
}

/// Splits the entries of a node into two non-empty halves of roughly equal bytes.
fn split_in_half(node: Node) -> (Node, Node) {
    match node {
        Node::Leaf(mut items) => {
            let sizes: Vec<usize> = items
                .iter()
                .map(|(_, v)| LEAF_ENTRY_OVERHEAD + v.len())
                .collect();
            let at = byte_split(&sizes);
            let right = items.split_off(at);
            (Node::Leaf(items), Node::Leaf(right))
        }
        Node::Internal(mut entries) => {
            let sizes = alloc::vec![INTERNAL_ENTRY; entries.len()];
            let at = byte_split(&sizes);
            let right = entries.split_off(at);
            (Node::Internal(entries), Node::Internal(right))
        }
    }
}

/// Lowers the root while it is an internal node with a single child.
fn collapse_root<S: NodeStore>(store: &mut S, tree: &mut Tree) -> Result<()> {
    while !tree.is_empty() {
        let (node, _) = read_node(store, tree.root)?;
        match node {
            Node::Internal(children) if children.len() == 1 => {
                tree.root = children[0].1;
            }
            _ => break,
        }
    }
    Ok(())
}

/// Returns the item with the largest key `<= key`, if any.
///
/// Descends to `key`. If that leaf holds no such item, the answer is the last item of the
/// nearest subtree to the left, found by backtracking along the descent path.
pub fn floor<S: NodeStore>(store: &mut S, tree: &Tree, key: Key) -> Result<Option<(Key, Vec<u8>)>> {
    if tree.is_empty() {
        return Ok(None);
    }
    let mut path: Vec<(Vec<(Key, u64)>, usize)> = Vec::new();
    let mut ptr = tree.root;
    loop {
        let (node, _) = read_node(store, ptr)?;
        match node {
            Node::Leaf(items) => {
                let at = items.partition_point(|(k, _)| *k <= key);
                if at > 0 {
                    return Ok(Some(items[at - 1].clone()));
                }
                break;
            }
            Node::Internal(children) => {
                let idx = child_index(&children, key);
                ptr = children[idx].1;
                path.push((children, idx));
            }
        }
    }
    while let Some((children, idx)) = path.pop() {
        if idx > 0 {
            return last_item(store, children[idx - 1].1).map(Some);
        }
    }
    Ok(None)
}

/// Returns the largest item in the subtree rooted at `ptr`.
fn last_item<S: NodeStore>(store: &mut S, mut ptr: u64) -> Result<(Key, Vec<u8>)> {
    loop {
        let (node, _) = read_node(store, ptr)?;
        match node {
            Node::Leaf(mut items) => return items.pop().ok_or(Error::CorruptNode),
            Node::Internal(children) => {
                ptr = children.last().ok_or(Error::CorruptNode)?.1;
            }
        }
    }
}

/// Returns all items with `from <= key <= to`, in key order.
pub fn range<S: NodeStore>(
    store: &mut S,
    tree: &Tree,
    from: Key,
    to: Key,
) -> Result<Vec<(Key, Vec<u8>)>> {
    let mut out = Vec::new();
    if !tree.is_empty() {
        range_rec(store, tree.root, from, to, &mut out)?;
    }
    Ok(out)
}

fn range_rec<S: NodeStore>(
    store: &mut S,
    ptr: u64,
    from: Key,
    to: Key,
    out: &mut Vec<(Key, Vec<u8>)>,
) -> Result<()> {
    let (node, _) = read_node(store, ptr)?;
    match node {
        Node::Leaf(items) => {
            out.extend(items.into_iter().filter(|(k, _)| *k >= from && *k <= to));
        }
        Node::Internal(children) => {
            for (i, &(lo, child)) in children.iter().enumerate() {
                let next_lo = children.get(i + 1).map(|c| c.0);
                let starts_before_to = lo <= to;
                let ends_after_from = next_lo.is_none_or(|next| next > from);
                if starts_before_to && ends_after_from {
                    range_rec(store, child, from, to, out)?;
                }
            }
        }
    }
    Ok(())
}

/// Appends every node block reachable from `root` (0 = empty) to `out`.
pub fn collect_blocks<S: NodeStore>(store: &mut S, root: u64, out: &mut Vec<u64>) -> Result<()> {
    if root == 0 {
        return Ok(());
    }
    let mut stack = alloc::vec![root];
    while let Some(ptr) = stack.pop() {
        out.push(ptr);
        let (node, _) = read_node(store, ptr)?;
        if let Node::Internal(children) = node {
            stack.extend(children.into_iter().map(|(_, child)| child));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MemDevice;
    use crate::mkfs::{FormatOptions, format};
    use crate::store::BlockStore;

    pub(crate) fn new_store(block_size: u32, device_bytes: usize) -> BlockStore<MemDevice> {
        let mut dev = MemDevice::new(device_bytes);
        format(
            &mut dev,
            &FormatOptions {
                block_size,
                uuid: [1; 16],
                dir_hash_key: [2; 16],
                creation_time: 0,
                log_blocks: 16,
            },
        )
        .unwrap();
        BlockStore::open(dev).unwrap()
    }

    fn value(i: u64) -> Vec<u8> {
        let mut v = i.to_le_bytes().to_vec();
        v.extend_from_slice(&[0xAB; 12]);
        v
    }

    #[test]
    fn node_codec_round_trips_and_detects_corruption() {
        let node = Node::Leaf(alloc::vec![(5, b"five".to_vec()), (9, b"nine".to_vec())]);
        let meta = NodeMeta {
            tree_type: 3,
            transaction_seq: 11,
        };
        let alg = ChecksumAlgorithm::Crc32c;
        let mut bytes = encode(&node, meta, 512, alg).unwrap();
        assert_eq!(decode(&bytes, alg).unwrap(), (node, meta));

        bytes[HEADER] ^= 1;
        assert_eq!(decode(&bytes, alg), Err(Error::ChecksumMismatch));
    }

    #[test]
    fn insert_get_range_delete_across_many_splits() {
        let mut store = new_store(512, 1024 * 1024);
        let mut tree = Tree::empty(42);
        for i in 0..500u64 {
            let k = (i * 7919) % 500; // 7919 is prime, so this visits every key once.
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
            if i % 25 == 24 {
                store.put_tree(42, 0, &tree).unwrap();
                store.commit().unwrap();
            }
        }
        for k in 0..500u64 {
            assert_eq!(
                get(&mut store, &tree, Key::from(k)).unwrap(),
                Some(value(k))
            );
        }
        let all = range(&mut store, &tree, 0, Key::MAX).unwrap();
        assert_eq!(all.len(), 500);
        assert!(all.windows(2).all(|w| w[0].0 < w[1].0));

        for k in (0..500u64).step_by(2) {
            assert!(delete(&mut store, &mut tree, Key::from(k)).unwrap());
            if k % 50 == 0 {
                store.put_tree(42, 0, &tree).unwrap();
                store.commit().unwrap();
            }
        }
        assert!(!delete(&mut store, &mut tree, 0).unwrap());
        assert_eq!(range(&mut store, &tree, 0, Key::MAX).unwrap().len(), 250);
        for k in 0..500u64 {
            let found = get(&mut store, &tree, Key::from(k)).unwrap();
            assert_eq!(found.is_some(), k % 2 == 1);
        }
    }

    #[test]
    fn delete_everything_empties_the_tree() {
        let mut store = new_store(512, 256 * 1024);
        let mut tree = Tree::empty(9);
        for k in 0..60u64 {
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
        }
        for k in 0..60u64 {
            assert!(delete(&mut store, &mut tree, Key::from(k)).unwrap());
        }
        assert!(tree.is_empty());
    }

    #[test]
    fn committed_tree_survives_reopen_and_uncommitted_changes_do_not() {
        let mut store = new_store(1024, 256 * 1024);
        let mut tree = Tree::empty(7);
        for k in 0..40u64 {
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
        }
        store.put_tree(7, 0, &tree).unwrap();
        store.commit().unwrap();

        insert(&mut store, &mut tree, 1000, &value(1000)).unwrap();
        store.put_tree(7, 0, &tree).unwrap(); // not committed

        let mut store = BlockStore::open(store.into_device()).unwrap();
        let tree = store.get_tree(7, 0).unwrap();
        assert_eq!(get(&mut store, &tree, 1000).unwrap(), None);
        assert_eq!(get(&mut store, &tree, 39).unwrap(), Some(value(39)));
    }

    #[test]
    fn deleting_most_keys_merges_nodes_and_keeps_the_rest() {
        // Nothing is released before a commit, so the device must hold every path copy.
        let mut store = new_store(512, 8 * 1024 * 1024);
        let mut tree = Tree::empty(7);
        for k in 0..400u64 {
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
        }
        let mut before = Vec::new();
        collect_blocks(&mut store, tree.root, &mut before).unwrap();

        for k in (0..400u64).filter(|k| k % 10 != 0) {
            assert!(delete(&mut store, &mut tree, Key::from(k)).unwrap());
        }
        let mut after = Vec::new();
        collect_blocks(&mut store, tree.root, &mut after).unwrap();
        assert!(
            after.len() * 3 <= before.len(),
            "{} nodes after deleting, {} before",
            after.len(),
            before.len()
        );

        for k in 0..400u64 {
            let found = get(&mut store, &tree, Key::from(k)).unwrap();
            assert_eq!(found.is_some(), k % 10 == 0, "key {k}");
        }
        let items = range(&mut store, &tree, 0, Key::MAX).unwrap();
        assert_eq!(items.len(), 40);
        assert!(items.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn mixed_value_sizes_match_a_model_through_deletes_and_redistribution() {
        // Values of very different sizes make siblings that cannot be merged, which is the case
        // redistribution handles. The tree must agree with a model after every step.
        use alloc::collections::BTreeMap;
        let mut store = new_store(512, 8 * 1024 * 1024);
        let mut tree = Tree::empty(9);
        let mut model: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let max = max_value_len(512);
        for step in 0..1500u64 {
            let r = next();
            let key = r % 400;
            if r % 4 == 0 {
                let was = model.remove(&key).is_some();
                assert_eq!(delete(&mut store, &mut tree, Key::from(key)).unwrap(), was);
            } else {
                let len = if (r >> 20) % 3 == 0 {
                    max
                } else {
                    1 + (r >> 12) as usize % 16
                };
                let v = alloc::vec![(key % 251) as u8; len];
                insert(&mut store, &mut tree, Key::from(key), &v).unwrap();
                model.insert(key, v);
            }
            if step % 50 == 0 {
                for k in 0..400u64 {
                    let got = get(&mut store, &tree, Key::from(k)).unwrap();
                    assert_eq!(got.as_ref(), model.get(&k), "key {k} at step {step}");
                }
                let items = range(&mut store, &tree, 0, Key::MAX).unwrap();
                let expect: Vec<(Key, Vec<u8>)> = model
                    .iter()
                    .map(|(k, v)| (Key::from(*k), v.clone()))
                    .collect();
                assert_eq!(items, expect, "range at step {step}");
            }
        }
    }

    /// Counts pairs of leaves that are next to each other in key order, both at most half full,
    /// and that would fit in one node together. Such a pair should have been merged or
    /// redistributed. Leaves may be in different parents.
    fn mergeable_underfull_pairs(store: &mut BlockStore<MemDevice>, tree: &Tree) -> usize {
        fn walk(store: &mut BlockStore<MemDevice>, ptr: u64, leaves: &mut Vec<usize>) {
            match read_node(store, ptr).unwrap().0 {
                Node::Leaf(items) => leaves.push(
                    HEADER
                        + FOOTER
                        + items
                            .iter()
                            .map(|(_, v)| LEAF_ENTRY_OVERHEAD + v.len())
                            .sum::<usize>(),
                ),
                Node::Internal(children) => {
                    for (_, child) in children {
                        walk(store, child, leaves);
                    }
                }
            }
        }
        let mut leaves = Vec::new();
        if !tree.is_empty() {
            walk(store, tree.root, &mut leaves);
        }
        let half = store.block_size() / 2;
        let block = store.block_size();
        leaves
            .windows(2)
            .filter(|w| {
                let (a, b) = (w[0], w[1]);
                a <= half && b <= half && a + b - (HEADER + FOOTER) <= block
            })
            .count()
    }

    #[test]
    fn random_deletions_keep_the_tree_valid_and_its_contents() {
        use alloc::collections::BTreeMap;
        for seed in 1..=5u64 {
            let mut store = new_store(512, 8 * 1024 * 1024);
            let mut tree = Tree::empty(14);
            let max = max_value_len(512);
            let mut state: u64 = 0x9E37_79B9_7F4A_7C15 ^ seed.wrapping_mul(0x1234_5678_9ABC);
            let mut next = move || {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state
            };
            let mut model = BTreeMap::new();
            for k in 0..600u64 {
                let len = if next() % 3 == 0 {
                    max
                } else {
                    1 + (next() % 16) as usize
                };
                let v = alloc::vec![k as u8; len];
                insert(&mut store, &mut tree, Key::from(k), &v).unwrap();
                model.insert(k, v);
            }
            for k in 0..600u64 {
                if next() % 3 != 0 {
                    assert!(delete(&mut store, &mut tree, Key::from(k)).unwrap());
                    model.remove(&k);
                }
            }
            check_invariants(&mut store, &tree).unwrap();
            let items = range(&mut store, &tree, 0, Key::MAX).unwrap();
            let expect: Vec<(Key, Vec<u8>)> = model
                .iter()
                .map(|(k, v)| (Key::from(*k), v.clone()))
                .collect();
            assert_eq!(items, expect, "seed {seed}");
        }
    }

    #[test]
    fn deletions_leave_no_mergeable_underfull_neighbours() {
        // Mixed value sizes, then two keys in three deleted at random. Seed 17 leaves an
        // underfull leaf beside a leaf in another parent that it could have been merged with
        // (found by a sweep over seeds and delete ratios). Leaves in different parents must be
        // rebalanced too, not only siblings under one parent.
        let mut store = new_store(512, 8 * 1024 * 1024);
        let mut tree = Tree::empty(13);
        let max = max_value_len(512);
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15 ^ 17u64.wrapping_mul(0x1234_5678_9ABC);
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for k in 0..600u64 {
            let len = if next() % 3 == 0 {
                max
            } else {
                1 + (next() % 16) as usize
            };
            insert(
                &mut store,
                &mut tree,
                Key::from(k),
                &alloc::vec![k as u8; len],
            )
            .unwrap();
        }
        for k in 0..600u64 {
            if next() % 3 != 0 {
                delete(&mut store, &mut tree, Key::from(k)).unwrap();
            }
        }
        let pairs = mergeable_underfull_pairs(&mut store, &tree);
        assert_eq!(pairs, 0, "adjacent leaves that could have been merged");
        check_invariants(&mut store, &tree).unwrap();
    }

    #[test]
    fn underfull_leaf_beside_a_full_sibling_is_rebalanced() {
        // Keys 0..30 have 4-byte values and keys 30..90 have 120-byte values. The first leaf
        // holds small values, so it can be underfull while its neighbour is full of big ones.
        // Deleting keys 0..=12 leaves the leaf of keys 12..19 with 7 entries (240 bytes, at
        // most half of a 512-byte node). Its sibling has 11 entries, so the two cannot merge.
        let mut store = new_store(512, 8 * 1024 * 1024);
        let mut tree = Tree::empty(9);
        let value = |k: u64| alloc::vec![k as u8; if k < 30 { 4 } else { 120 }];
        for k in 0..90u64 {
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
        }
        for k in 0..=12u64 {
            assert!(delete(&mut store, &mut tree, Key::from(k)).unwrap());
        }

        // Walk down the left edge to the level whose children are leaves.
        let mut ptr = tree.root;
        let children = loop {
            let Node::Internal(children) = read_node(&mut store, ptr).unwrap().0 else {
                panic!("reached a leaf above the leaf level");
            };
            if matches!(
                read_node(&mut store, children[0].1).unwrap().0,
                Node::Leaf(_)
            ) {
                break children;
            }
            ptr = children[0].1;
        };
        let leaf_len =
            |store: &mut BlockStore<MemDevice>, ptr: u64| match read_node(store, ptr).unwrap().0 {
                Node::Leaf(items) => items.len(),
                Node::Internal(_) => panic!("expected a leaf"),
            };
        // Without redistribution this leaf would still hold 7 entries.
        let first = leaf_len(&mut store, children[0].1);
        let second = leaf_len(&mut store, children[1].1);
        assert!(
            first >= 10,
            "the underfull leaf took entries from its sibling: {first}"
        );
        assert_eq!(first + second, 18, "no entries were lost");

        for k in 0..90u64 {
            let found = get(&mut store, &tree, Key::from(k)).unwrap();
            assert_eq!(found, (k > 12).then(|| value(k)), "key {k}");
        }
    }

    #[test]
    fn corrupted_node_is_rejected_at_mount() {
        let mut store = new_store(512, 256 * 1024);
        // Not the extent tree type: its values must decode as extents.
        let mut tree = Tree::empty(7);
        for k in 0..5u64 {
            insert(&mut store, &mut tree, Key::from(k), &value(k)).unwrap();
        }
        store.put_tree(7, 0, &tree).unwrap();
        store.commit().unwrap();

        let root = tree.root;
        let mut dev = store.into_device();
        crate::block::BlockDevice::write_at(&mut dev, root * 512 + 100, &[0xFF]).unwrap();
        assert!(BlockStore::open(dev).is_err());
    }

    #[test]
    fn oversized_value_is_rejected() {
        let mut store = new_store(512, 256 * 1024);
        let mut tree = Tree::empty(1);
        let big = alloc::vec![0u8; max_value_len(512) + 1];
        assert_eq!(
            insert(&mut store, &mut tree, 1, &big),
            Err(Error::ValueTooLarge)
        );
    }

    /// Writes one node straight to the store, bypassing the tree code, so a test can build a
    /// tree that the tree code would never produce.
    fn write_raw(store: &mut BlockStore<MemDevice>, tree_type: u64, node: &Node) -> u64 {
        let meta = NodeMeta {
            tree_type,
            transaction_seq: store.write_seq(),
        };
        let bytes = encode(node, meta, 512, ChecksumAlgorithm::Crc32c).unwrap();
        store.write_new_block(&bytes).unwrap()
    }

    #[test]
    fn invariant_check_accepts_a_random_workload_after_every_step() {
        // Small blocks force many splits, merges and redistributions. Every step is checked
        // with the whole-tree walk, not only the debug assertion inside insert and delete.
        let mut store = new_store(512, 4 * 1024 * 1024);
        let mut tree = Tree::empty(7);
        let mut model = alloc::collections::BTreeMap::new();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        for step in 0..3000u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let key = Key::from(seed % 700);
            if seed % 5 < 3 || model.is_empty() {
                let len = (seed >> 20) as usize % 40;
                let v = alloc::vec![(key % 251) as u8; len];
                insert(&mut store, &mut tree, key, &v).unwrap();
                model.insert(key, v);
            } else {
                let removed = delete(&mut store, &mut tree, key).unwrap();
                assert_eq!(removed, model.remove(&key).is_some(), "step {step}");
            }
            check_invariants(&mut store, &tree).unwrap_or_else(|e| panic!("step {step}: {e:?}"));
        }
        for (k, v) in &model {
            assert_eq!(
                get(&mut store, &tree, *k).unwrap().as_deref(),
                Some(v.as_slice())
            );
        }
    }

    #[test]
    fn invariant_check_rejects_a_key_outside_its_parents_range() {
        let mut store = new_store(512, 256 * 1024);
        let left = write_raw(&mut store, 7, &Node::Leaf(alloc::vec![(20, b"a".to_vec())]));
        let right = write_raw(&mut store, 7, &Node::Leaf(alloc::vec![(30, b"b".to_vec())]));
        // The separator says the right child starts at 10, so the left child must hold keys
        // below 10. Its key 20 breaks that.
        let root = write_raw(
            &mut store,
            7,
            &Node::Internal(alloc::vec![(0, left), (10, right)]),
        );
        let tree = Tree::from_root(root, 7);
        assert_eq!(check_invariants(&mut store, &tree), Err(Error::CorruptNode));
    }

    #[test]
    fn invariant_check_rejects_leaves_at_different_depths() {
        let mut store = new_store(512, 256 * 1024);
        let shallow = write_raw(&mut store, 7, &Node::Leaf(alloc::vec![(1, b"a".to_vec())]));
        let deep_leaf = write_raw(&mut store, 7, &Node::Leaf(alloc::vec![(50, b"b".to_vec())]));
        let deep = write_raw(&mut store, 7, &Node::Internal(alloc::vec![(0, deep_leaf)]));
        let root = write_raw(
            &mut store,
            7,
            &Node::Internal(alloc::vec![(0, shallow), (10, deep)]),
        );
        let tree = Tree::from_root(root, 7);
        assert_eq!(check_invariants(&mut store, &tree), Err(Error::CorruptNode));
    }

    #[test]
    fn invariant_check_reports_read_failures_as_read_failures() {
        let mut store = new_store(512, 256 * 1024);
        // A root that is not a block of this tree at all: the read fails, which is not a
        // structural violation.
        let tree = Tree::from_root(9_999_999, 7);
        assert!(matches!(
            walk_invariants(&mut store, &tree),
            Err(Violation::Read(_))
        ));
    }
}
