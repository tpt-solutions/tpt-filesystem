# tpt-filesystem-bench

`tpt-filesystem-bench` measures the throughput of a tpt-filesystem volume. It makes its own
scratch image in the temporary directory, runs its workloads, reports the results, and removes
the image.

> **Status:** pre-release. These are local measurements of this implementation only. They are
> not comparisons with other filesystems, and they are not a performance guarantee.

## Usage

```text
tpt-filesystem-bench [--quick]
```

Run the full suite:

```bash
cargo run --release -p tpt-filesystem-bench
```

Run a quick pass to check that the benchmark works:

```bash
cargo run -p tpt-filesystem-bench -- --quick
```

Build in release mode for numbers you intend to record. Debug builds are much slower and do not
measure the code you would ship.

## Workloads

The full suite uses a 256 MiB scratch device and does three things:

- writes one 32 MiB file in 64 KiB chunks, then reads it back
- creates 2000 small files of 4 KiB each, then reads them back
- reports the read cache's hit and miss counts, and hit rate

`--quick` shrinks every workload to a 16 MiB device, a 1 MiB file, 20 files of 512 bytes, for a
smoke test. Its numbers are not meaningful.

Each workload prints its timing and rate. The cache line shows the hits, misses, and hit rate of
the block cache during the run.

## Caveats

- The scratch image is removed when the run ends, including after an error.
- Results depend on the host's disk, the temporary directory's filesystem, and the CPU. Record
  the host with any number you keep.
- The benchmark uses the same library code as the tools. It does not isolate one layer.

## Exit status

| Code | Meaning |
| --- | --- |
| 0 | All workloads completed. |
| 1 | The scratch image could not be created or used, or the arguments are wrong. |

## Related tools

- [`tpt-filesystem-mkfs`](../tpt-filesystem-mkfs) formats an image, the same way the benchmark
  does for its scratch image.
- The [TODO](../../TODO.md) records the release bench numbers and the remaining write cost.

## Testing

```bash
cargo test -p tpt-filesystem-bench
```

`tests/cli.rs` runs the binary with `--quick`.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](../../LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](../../LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option. See the [changelog](CHANGELOG.md) for what has changed.
