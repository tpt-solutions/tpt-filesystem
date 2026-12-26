# tpt-filesystem-core

The core library of tpt-filesystem, a Copy-on-Write filesystem. It holds the on-disk format,
the B-tree and store, the intent log, checksums, snapshots, subvolumes, quotas, POSIX-style
file operations, and the checkers (`scrub`, `fsck`). The command-line tools and the FUSE
driver in this repository are thin frontends over this crate.

> **Status:** pre-release. The on-disk format is not yet frozen for users. Do not store data
> you cannot lose. See [SPEC.md](../../SPEC.md) for the design and [TODO.md](../../TODO.md)
> for open work.

## What it provides

- **Copy-on-write storage.** No block is overwritten in place. A change writes new B-tree
  nodes and data blocks, then updates the parents up to the root tree.
- **Durability.** `Volume::sync` logs node images and a commit record to the intent log.
  `Volume::commit` checkpoints. Mount replays committed transactions. A crash loses changes
  made after the last `sync` or `commit`, and never leaves a half-applied transaction.
- **Integrity.** A CRC-32C checksum per data block by default, or SHA-256 (feature `sha256`).
  Every read verifies its checksum. Superblocks have two redundant copies.
- **Files and directories.** Extent-mapped data with coalesced runs, hashed directories
  (SipHash-2-4), hard and symbolic links, special files, extended attributes, POSIX ACLs,
  holes, and `seek_data` / `seek_hole`.
- **Subvolumes and snapshots.** A snapshot copies its subvolume item for item, so its cost is
  proportional to the subvolume's size. Shared, copy-on-write snapshots are not built yet
  (SPEC.md, Appendix B31). Writable copies are supported, as are `send` / `receive` streams
  with a digest check on receive.
- **Quotas.** Per-subvolume quotas, plus user and group quotas within a subvolume, with a
  cross-subvolume report.
- **Maintenance.** `scrub` verifies every checksum. `fsck` checks structure and accounting,
  and can repair what has one right answer. `repair_from_snapshots` rewrites damaged data
  blocks from a snapshot copy that verifies. `defragment` moves split files into free runs.

## Feature flags

| Feature | Default | Effect |
| --- | --- | --- |
| `std` | yes | Adds file-backed devices (`FileDevice`), `SharedVolume`, and the `send` module. Without it the crate is `no_std` and uses `alloc` only. |
| `sha256` | yes | SHA-256 data checksums, through the `sha2` crate. Without it, a SHA-256 volume is refused on mount. |

`lz4` and `zstd` are deferred (SPEC.md, Appendix B38). The library has no compression yet.

The crate forbids `unsafe` code (`#![forbid(unsafe_code)]`). It has no knowledge of kernel
APIs and builds on Linux, macOS and Windows.

## Usage

Add the crate to a project:

```toml
[dependencies]
tpt-filesystem-core = { path = "crates/tpt-filesystem-core" }
```

Format a file-backed image and create a file in it:

```rust
use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

fn main() -> tpt_filesystem_core::Result<()> {
    let mut dev = FileDevice::create("disk.img", 256 << 20)?;
    format(
        &mut dev,
        &FormatOptions {
            block_size: 4096,
            uuid: [1; 16],          // use random bytes in practice
            dir_hash_key: [2; 16],  // use random bytes in practice
            creation_time: 0,
            log_blocks: (128 << 20) / 4096,
        },
    )?;

    let mut vol = Volume::open(dev)?;
    vol.create_root(0)?;
    let ino = vol.create(ROOT_INODE, "hello.txt", FileType::Regular, 0o644, 1)?;
    vol.write(ino, 0, b"hello", 1)?;
    vol.sync()?;
    Ok(())
}
```

Timestamps are nanoseconds supplied by the caller (`now` arguments). The core never reads a
clock, which keeps it `no_std`-friendly and makes tests deterministic.

Errors are returned as `tpt_filesystem_core::Error`. Its variants map to Linux errno values
where a frontend needs them, so the FUSE driver can report them as the kernel expects.

## Module map

| Module | Role |
| --- | --- |
| `block` | The `BlockDevice` trait, `FileDevice` and `MemDevice` |
| `superblock`, `layout` | On-disk superblock (A/B copies) and explicit little-endian field access |
| `btree` | Generic copy-on-write B-tree over `(tree id, key)` |
| `store` | Root tree of trees, allocator, checksums, read cache, checkpoints |
| `intent_log` | Write-ahead log: logging, replay at mount, checkpointing |
| `volume` | The POSIX-style API (`Volume`): files, directories, links, xattrs, ACLs, quotas |
| `inode`, `directory`, `extent`, `xattr`, `acl` | Per-file record codecs and trees |
| `subvolume`, `refcount` | Subvolumes, snapshots, and reachability walks |
| `quota`, `permissions` | Quota accounting and permission checks |
| `checksum`, `scrub`, `fsck` | Checksums, scrub, and the consistency checker |
| `mkfs` | Formatting a device |
| `send` (std + sha256) | Path-based send and receive streams |
| `shared` (std) | `SharedVolume`, a mutex-guarded `Volume` |
| `cache` | LRU block cache |

Design notes for each area are in [docs/ARCHITECTURE.md](../../docs/ARCHITECTURE.md).

## Testing

```bash
cargo test -p tpt-filesystem-core
```

The integration tests in `tests/` cover loopback images at several block sizes, crash
recovery (a device that drops every write after a chosen count is swept across every write
point), torn writes, corruption and single-byte flips, a model test, POSIX behaviour,
permissions, quotas, snapshots, send and receive, and fsck repair. Crash tests cover whole-write
loss, and torn writes are covered separately. They do not model torn writes inside one
block.

## Limits

- Single writer. `SharedVolume` serializes writes; it does not add parallelism.
- One device. No pooling, mirroring, or device replacement.
- No shrink and no reflinks.
- Metadata damage is not repaired. `fsck --repair` fixes only what has one right answer.
- Defragmentation needs a free run as long as each split file.

## Minimum supported Rust version

1.88, set by `rust-version` in the workspace `Cargo.toml`.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](../../LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](../../LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option. See the [changelog](CHANGELOG.md) for what has changed.
