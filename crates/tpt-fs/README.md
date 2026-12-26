# tpt-fs

`tpt-fs` is the management command for tpt-filesystem images. It manages subvolumes,
snapshots, quotas, file attribute flags, growth, send and receive streams, defragmentation,
and data repair.

> **Status:** pre-release. Most commands write to the image. Run them on an unmounted image,
> except where noted. Do not store data you cannot lose.

## Usage

```text
tpt-fs IMAGE subvolume list [--json]
tpt-fs IMAGE subvolume snapshot NAME
tpt-fs IMAGE subvolume delete ID
tpt-fs IMAGE subvolume usage ID [--json]
tpt-fs IMAGE quota show [--json]
tpt-fs IMAGE quota set [--blocks N] [--inodes N]
tpt-fs IMAGE quota clear
tpt-fs IMAGE quota owner show|set|clear user|group ID [--blocks N] [--inodes N]
tpt-fs IMAGE quota enable
tpt-fs IMAGE quota report [--json]
tpt-fs IMAGE grow BYTES
tpt-fs IMAGE send NAME [--base BASE] > stream
tpt-fs IMAGE receive NAME < stream
tpt-fs IMAGE defrag
tpt-fs IMAGE repair-data
tpt-fs IMAGE attr show INODE
tpt-fs IMAGE attr set INODE immutable|append-only|nodump|none ...
```

## Commands

### Subvolumes and snapshots

`subvolume list` shows the subvolumes. `subvolume snapshot NAME` creates a read-only snapshot
of the default subvolume. `subvolume delete ID` removes a subvolume, and `subvolume usage ID`
shows what it uses.

A snapshot is a full copy of the subvolume, so it takes time and space proportional to the
subvolume's size. Copy-on-write sharing between snapshots is not built yet.

### Quotas

Quotas are per subvolume. `quota set` sets limits on the default subvolume, and `quota owner`
sets limits for a user or group within it. `quota report` shows usage across subvolumes.
`quota enable` turns quotas on with no limits, if they are not already on.

### Growth

`grow BYTES` extends the image file, then the filesystem. A K, M or G suffix is allowed.

### Send and receive

`send NAME` writes a subvolume to stdout as a stream. With `--base BASE`, it writes only the
changes since that snapshot. `receive NAME` reads a stream from stdin into a new writable
subvolume. A failed receive removes its partial subvolume.

### Defragmentation and repair

`defrag` moves each split file into one free run. It needs a free run as long as the file, so
on a nearly full image some files stay split.

`repair-data` rewrites damaged data blocks of the default subvolume from the first snapshot copy
that verifies. It exits with status 1 if some damage has no good copy.

### File attribute flags

`attr show INODE` shows the attribute flags of a file, by inode number. `attr set INODE` sets
them. Setting the protected flags (immutable, append-only) is allowed because the command runs as
root.

## JSON output

`--json` is accepted by `subvolume list`, `subvolume usage`, `quota show`, `quota report`, and
`quota owner show`.

## Exit status

| Code | Meaning |
| --- | --- |
| 0 | Success. |
| 1 | Any error. The message goes to stderr, and names the subvolume or image where it can. |

## Related tools

- [`tpt-filesystem-mkfs`](../tpt-filesystem-mkfs) creates an image.
- [`tpt-filesystem-fsck`](../tpt-filesystem-fsck) and
  [`tpt-filesystem-scrub`](../tpt-filesystem-scrub) check it.
- [`tpt-filesystem-fuse`](../tpt-filesystem-fuse) mounts it.
- The [user guide](../../docs/USER_GUIDE.md) and the [admin guide](../../docs/ADMIN_GUIDE.md)
  describe snapshots, quotas, backup, and capacity in more detail. Man pages are in
  [docs/man](../../docs/man).

## Testing

```bash
cargo test -p tpt-fs
```

`tests/cli.rs` runs the binary against scratch images.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](../../LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](../../LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option. See the [changelog](CHANGELOG.md) for what has changed.
