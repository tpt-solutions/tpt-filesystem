# Changelog

All notable changes to `tpt-fs` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/) once it is released.

No release has been tagged yet. The workspace version is 0.1.0.

## [Unreleased]

### Added

- `tpt-fs` binary, with subvolume list, snapshot (a full copy), delete, and usage commands.
- Quota commands: `quota show`, `set`, `clear`, `enable`, `report`, and per-user and per-group
  limits with `quota owner`.
- `--json` output for subvolume and quota listings.
- `grow` to extend an image file and its filesystem, with K, M and G suffixes.
- `send` and `receive` for subvolume streams, with `--base` for incremental sends.
- `defrag` to move split files into free runs.
- `repair-data` to rewrite damaged data blocks from a snapshot copy that verifies.
- `attr show` and `attr set` for file attribute flags, by inode number.
- Man pages for the tpt-filesystem commands in `docs/man/`.
- Error messages name the subvolume or image where they can.
- CLI tests in `tests/cli.rs`.
