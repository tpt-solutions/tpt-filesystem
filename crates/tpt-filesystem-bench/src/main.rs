// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-filesystem-bench`: measures a volume on a scratch image file.
//!
//! Usage: `tpt-filesystem-bench [--quick]`
//!
//! The suite writes and reads one large file in 64 KiB chunks, creates and reads many small
//! files, and reports the read cache's hit rate. It makes its own image in the temporary
//! directory and removes it afterwards. These are local measurements of this implementation
//! only. Comparisons with other filesystems are not made here.
//!
//! `--quick` shrinks every workload, for a smoke test.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const CHUNK: usize = 64 * 1024;

/// Sizes of each workload.
struct Scale {
    large_mib: usize,
    small_files: usize,
    small_bytes: usize,
    device_mib: u64,
}

const FULL: Scale = Scale {
    large_mib: 32,
    small_files: 2000,
    small_bytes: 4096,
    device_mib: 256,
};

const QUICK: Scale = Scale {
    large_mib: 1,
    small_files: 20,
    small_bytes: 512,
    device_mib: 16,
};

/// A scratch image, removed when dropped.
struct ScratchImage(PathBuf);

impl Drop for ScratchImage {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn main() -> ExitCode {
    let quick = std::env::args().any(|a| a == "--quick");
    let scale = if quick { &QUICK } else { &FULL };
    let image =
        ScratchImage(std::env::temp_dir().join(format!("tpt-bench-{}.img", std::process::id())));
    match run(&image.0, scale) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("tpt-filesystem-bench: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(path: &Path, scale: &Scale) -> Result<(), String> {
    let err = |what: &str, e: tpt_filesystem_core::Error| format!("{what}: {e}");
    let mut dev = FileDevice::create(path, scale.device_mib << 20)
        .map_err(|e| format!("cannot create image: {e}"))?;
    format(
        &mut dev,
        &FormatOptions {
            block_size: 4096,
            uuid: [0xB; 16],
            dir_hash_key: [0xB; 16],
            creation_time: 0,
            log_blocks: 64,
        },
    )
    .map_err(|e| err("format", e))?;
    let mut vol = Volume::open(dev).map_err(|e| err("open", e))?;
    vol.create_root(0).map_err(|e| err("create root", e))?;

    let big = vol
        .create(ROOT_INODE, "large", FileType::Regular, 0o644, 0)
        .map_err(|e| err("create", e))?;
    let total = scale.large_mib << 20;
    let chunk = vec![0x5Au8; CHUNK];
    let write = timed(|| -> Result<(), String> {
        for offset in (0..total).step_by(CHUNK) {
            vol.write(big, offset as u64, &chunk, 1)
                .map_err(|e| err("write", e))?;
        }
        vol.commit().map_err(|e| err("commit", e))
    })?;
    report("sequential write", total, write);

    let read = timed(|| -> Result<(), String> {
        for offset in (0..total).step_by(CHUNK) {
            vol.read(big, offset as u64, CHUNK)
                .map_err(|e| err("read", e))?;
        }
        Ok(())
    })?;
    report("sequential read", total, read);

    let small = vec![0xC3u8; scale.small_bytes];
    let create = timed(|| -> Result<(), String> {
        for i in 0..scale.small_files {
            let name = format!("f{i}");
            let ino = vol
                .create(ROOT_INODE, &name, FileType::Regular, 0o644, 2)
                .map_err(|e| err("create", e))?;
            vol.write(ino, 0, &small, 2).map_err(|e| err("write", e))?;
        }
        vol.commit().map_err(|e| err("commit", e))
    })?;
    report_ops("small-file create", scale.small_files, create);

    let reread = timed(|| -> Result<(), String> {
        for i in 0..scale.small_files {
            let name = format!("f{i}");
            let ino = vol
                .lookup(ROOT_INODE, &name)
                .map_err(|e| err("lookup", e))?
                .ok_or("lookup: missing file")?
                .inode;
            vol.read(ino, 0, scale.small_bytes)
                .map_err(|e| err("read", e))?;
        }
        Ok(())
    })?;
    report_ops("small-file read", scale.small_files, reread);

    let blocks = vol.cache_stats();
    report_hits("block read cache", blocks.hits, blocks.misses);
    let (hits, misses) = vol.extent_cache_stats();
    report_hits("extent lookup cache", hits, misses);
    Ok(())
}

/// Prints the hits, misses and hit rate of a cache.
fn report_hits(label: &str, hits: u64, misses: u64) {
    let lookups = hits + misses;
    let rate = if lookups == 0 {
        0.0
    } else {
        hits as f64 * 100.0 / lookups as f64
    };
    println!("{label:>20}: {hits} hits, {misses} misses, {rate:.1}% hit rate");
}

/// Runs `f` and returns how long it took, or its error.
fn timed(f: impl FnOnce() -> Result<(), String>) -> Result<Duration, String> {
    let start = Instant::now();
    f()?;
    Ok(start.elapsed())
}

fn report(label: &str, bytes: usize, elapsed: Duration) {
    let mib = bytes as f64 / (1024.0 * 1024.0);
    let secs = elapsed.as_secs_f64().max(1e-9);
    println!(
        "{label:<20} {:>10.1} MiB/s  ({mib:.0} MiB in {secs:.3} s)",
        mib / secs
    );
}

fn report_ops(label: &str, ops: usize, elapsed: Duration) {
    let secs = elapsed.as_secs_f64().max(1e-9);
    println!(
        "{label:<20} {:>10.0} ops/s  ({ops} in {secs:.3} s)",
        ops as f64 / secs
    );
}
