# Changelog

All notable changes to `tpt-filesystem-scrub` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/) once it is released.

No release has been tagged yet. The workspace version is 0.1.0.

## [Unreleased]

### Added

- `tpt-filesystem-scrub` binary. It verifies every metadata node and data checksum on an
  image.
- `--repair`, which rewrites each damaged data block of the default subvolume from the first
  snapshot copy that verifies, then scrubs again.
- Exit status 0 when every block verifies, 2 when a block fails, and 1 when the image cannot
  be opened.
- CLI tests in `tests/cli.rs`.
- `--log FILE` with `--repair`. Each block repaired, and each block with no good copy, is
  appended to FILE with a line for the pass, in the same format as `tpt-filesystem-fsck --log`.
