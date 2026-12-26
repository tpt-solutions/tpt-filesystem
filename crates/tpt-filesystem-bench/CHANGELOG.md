# Changelog

All notable changes to `tpt-filesystem-bench` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/) once it is released.

No release has been tagged yet. The workspace version is 0.1.0.

## [Unreleased]

### Added

- `tpt-filesystem-bench` binary. It measures sequential large-file and small-file workloads on
  a scratch image in the temporary directory, and removes the image afterwards.
- `--quick`, which shrinks every workload for a smoke test.
- Read-cache hit and miss counts, and the hit rate, reported after the run.
- CLI tests in `tests/cli.rs`.
