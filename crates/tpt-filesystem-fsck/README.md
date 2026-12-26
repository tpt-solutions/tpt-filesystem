# tpt-filesystem-fsck

`tpt-filesystem-fsck` checks the consistency of a tpt-filesystem image and, with `--repair`,
fixes the problems that have one clear correct answer.

> **Status:** pre-release. Run it on an unmounted image. Do not store data you cannot lose.

## Usage

```text
tpt-filesystem-fsck [--repair] [--log FILE] IMAGE
```

Check an image without changing it:

```bash
tpt-filesystem-fsck disk.img
```

Check and repair it, logging each fix:

```bash
tpt-filesystem-fsck --repair --log /var/log/tpt-fsck.log disk.img
```

## What it checks

For every subvolume:

- directories and their entries
- inodes, and link counts
- block counts
- extents
- checksums

For the device as a whole: block accounting.

## What `--repair` fixes

`--repair` changes only what can be fixed without guessing:

- dangling directory entries are removed
- orphans are linked into `lost+found`
- link counts and block counts are corrected
- stale checksums are removed

It does not fix corrupt inodes or extents, missing checksums, or damaged data. It reports them.
Damaged data is repaired from a snapshot by the library (`Volume::repair_from_snapshots`), not
by this command. Use `tpt-fs IMAGE repair-data` for that.

## The repair log

With `--log FILE` and `--repair`, each fix is appended to FILE: one line per fixed problem, then
one line for the pass. Each line starts with the time in nanoseconds since the Unix epoch, then
the image path.

## Intent log

Opening an image replays a pending intent log. That is a write, even without `--repair`. The
library documents this, and it is the only change a check-only run makes.

## Exit status

| Code | Meaning |
| --- | --- |
| 0 | The image is consistent, after any repair. |
| 2 | Problems remain. |
| 1 | The image cannot be opened, or the arguments are wrong. |

## Related tools

- [`tpt-filesystem-scrub`](../tpt-filesystem-scrub) verifies every checksum. It is a separate
  check, and it also replays the intent log on open.
- [`tpt-fs`](../tpt-fs) with `repair-data` rewrites damaged data blocks from snapshots.
- The [admin guide](../../docs/ADMIN_GUIDE.md) describes routine checks and recovery.

The checker itself is `fsck.rs` in [`tpt-filesystem-core`](../tpt-filesystem-core).

## Testing

```bash
cargo test -p tpt-filesystem-fsck
```

`tests/cli.rs` holds the end-to-end checks of the command.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](../../LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](../../LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option. See the [changelog](CHANGELOG.md) for what has changed.
