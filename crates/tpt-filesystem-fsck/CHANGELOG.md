# Changelog

All notable changes to `tpt-filesystem-fsck` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/) once it is released.

No release has been tagged yet. The workspace version is 0.1.0.

## [Unreleased]

### Added

- `tpt-filesystem-fsck` binary. It checks directories, inodes, link and block counts, extents,
  checksums, and the device's block accounting, for every subvolume.
- `--repair`, which fixes dangling entries, orphans (linked into `lost+found`), counts, and
  stale checksums.
- `--log FILE`, which appends each repair to FILE with a timestamp and the image path.
- Exit status 0 for consistent, 2 for problems that remain, and 1 when the image cannot be
  opened.
- CLI tests in `tests/cli.rs`.
- Reports a damaged intent log header (`IntentLogDiscarded`). Mount discarded the log, so changes
  that were only in it are lost. Exit status 2 until the next check finds the log intact.
