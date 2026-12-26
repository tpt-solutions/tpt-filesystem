# tpt-filesystem-mkfs

`tpt-filesystem-mkfs` formats a file as a new tpt-filesystem image. It writes the superblock
copies, an empty intent log, and a root directory, so the image can be mounted or managed at
once.

> **Status:** pre-release. Do not store data you cannot lose. See the
> [user guide](../../docs/USER_GUIDE.md) for the rest of the toolset.

## Usage

```text
tpt-filesystem-mkfs [--size SIZE] [--block-size BYTES] [--log-size SIZE]
                    [--checksum crc32c|sha256] [--force] IMAGE
```

Create a 256 MiB image with the defaults:

```bash
tpt-filesystem-mkfs disk.img
```

Create a 1 GiB image with 4 KiB blocks and SHA-256 checksums:

```bash
tpt-filesystem-mkfs --size 1G --block-size 4096 --checksum sha256 disk.img
```

Overwrite an existing image:

```bash
tpt-filesystem-mkfs --size 512M --force disk.img
```

## Options

| Option | Default | Notes |
| --- | --- | --- |
| `--size SIZE` | `256M` | Image size. Accepts `K`, `M` or `G` suffixes, which are powers of 1024. Must be larger than the intent log. |
| `--block-size BYTES` | `4096` | A power of two from 512 to 65536. Blocks are the unit of allocation, so a small file uses a whole block. |
| `--log-size SIZE` | `128M` | Size of the intent log, which follows the superblock copies. SPEC.md suggests 128 MiB. |
| `--checksum ALG` | `crc32c` | `crc32c` or `sha256`. SHA-256 needs the crate's `sha256` feature, which is on by default. |
| `--force` | off | Overwrite IMAGE if it already exists. Without it, mkfs refuses. |

The defaults were chosen so the default image has room for data after its log.

## Exit status

| Code | Meaning |
| --- | --- |
| 0 | The image was formatted. |
| 1 | An option was invalid, the image exists without `--force`, or formatting failed. The message goes to stderr. |

## What it does not do

- It does not repair or check an image. Use `tpt-filesystem-fsck` and
  `tpt-filesystem-scrub`.
- It does not make a multi-device volume. There is one device per image.
- The random values for the filesystem UUID and the directory hash key come from the process
  hash seed, not an OS-level CSPRNG. The source documents this in `random_array`.

## Related tools

- [`tpt-filesystem-fsck`](../tpt-filesystem-fsck) checks an image.
- [`tpt-filesystem-scrub`](../tpt-filesystem-scrub) verifies its checksums.
- [`tpt-fs`](../tpt-fs) manages subvolumes, snapshots, and quotas.
- [`tpt-filesystem-fuse`](../tpt-filesystem-fuse) mounts it on Linux.

The library side is [`tpt-filesystem-core`](../tpt-filesystem-core), in `mkfs.rs`.

## Testing

```bash
cargo test -p tpt-filesystem-mkfs
```

`tests/cli.rs` runs the binary against scratch images.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](../../LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](../../LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option. See the [changelog](CHANGELOG.md) for what has changed.
