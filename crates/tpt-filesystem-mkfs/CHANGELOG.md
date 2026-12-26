# Changelog

All notable changes to `tpt-filesystem-mkfs` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/) once it is released.

No release has been tagged yet. The workspace version is 0.1.0.

## [Unreleased]

### Added

- `tpt-filesystem-mkfs` binary. It formats an image file with a superblock, an empty intent
  log, and a root directory.
- `--size`, `--block-size`, `--log-size` (with `K`, `M`, and `G` suffixes), and `--checksum`
  (`crc32c` or `sha256`).
- `--force` to overwrite an existing image. Without it, mkfs refuses.
- CLI tests in `tests/cli.rs`.

### Fixed

- The default image size is 256 MiB, which leaves room for data after the default 128 MiB
  intent log. The earlier 64 MiB default had none.
