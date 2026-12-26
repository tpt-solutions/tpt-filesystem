# tpt-filesystem-scrub

`tpt-filesystem-scrub` verifies every checksum on a tpt-filesystem image. It reads each
metadata node and each data block, and reports any that fail. With `--repair` it rewrites
damaged data blocks from a snapshot copy that verifies.

> **Status:** pre-release. Run it on an unmounted image. Do not store data you cannot lose.

## Usage

```text
tpt-filesystem-scrub [--repair [--log FILE]] IMAGE
```

Verify an image:

```bash
tpt-filesystem-scrub disk.img
```

Verify it, repair damaged data from snapshots, and verify again:

```bash
tpt-filesystem-scrub --repair disk.img
```

## What `--repair` does

Each damaged data block of the default subvolume is rewritten from the first snapshot copy
that verifies. This is the same work as `tpt-fs IMAGE repair-data`. The image is then scrubbed
again, and the exit status describes what is left.

Metadata damage is not repaired. A damaged metadata node is reported, and the status stays
non-zero.

Add `--log FILE` to keep a record. Each block repaired and each block with no good copy is
appended to `FILE`, with a line for the pass. Lines begin with the time in nanoseconds since the
Unix epoch and the image path, as `tpt-filesystem-fsck --log` writes them:

```bash
tpt-filesystem-scrub --repair --log /var/log/tpt-repairs.log disk.img
```

## Intent log

Opening the image may replay its intent log and reset it. This is the only write a plain scrub
makes.

## Exit status

| Code | Meaning |
| --- | --- |
| 0 | Every block verifies. |
| 2 | At least one block fails, or some damage remains after `--repair`. |
| 1 | The image cannot be opened, or the arguments are wrong. |

## Related tools

- [`tpt-filesystem-fsck`](../tpt-filesystem-fsck) checks structure and accounting, and can
  repair some of it.
- [`tpt-fs`](../tpt-fs) `repair-data` does the data repair directly.
- The [admin guide](../../docs/ADMIN_GUIDE.md) covers routine checks, including scrub.

The verification code is `scrub.rs` in [`tpt-filesystem-core`](../tpt-filesystem-core).

## Testing

```bash
cargo test -p tpt-filesystem-scrub
```

`tests/cli.rs` holds the end-to-end checks of the command.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](../../LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](../../LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option. See the [changelog](CHANGELOG.md) for what has changed.
