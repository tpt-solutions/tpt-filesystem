// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-filesystem-mkfs`: formats an image file as a new tpt-filesystem.
//!
//! Usage: `tpt-filesystem-mkfs [--size SIZE] [--block-size BYTES] [--log-size SIZE]
//! [--checksum crc32c|sha256] [--force] IMAGE`
//!
//! Sizes accept a `K`, `M`, or `G` suffix (powers of 1024). Defaults: 256M image, 4096-byte
//! blocks, a 128M intent log (SPEC.md section 5), and CRC-32C checksums. The image is
//! created with a root directory. An existing image is only overwritten with `--force`.

#![forbid(unsafe_code)]

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::checksum::ChecksumAlgorithm;
use tpt_filesystem_core::mkfs::{FormatOptions, format_with_checksum};
use tpt_filesystem_core::volume::Volume;

const USAGE: &str = "usage: tpt-filesystem-mkfs [--size SIZE] [--block-size BYTES] [--log-size SIZE] [--checksum crc32c|sha256] [--force] IMAGE";
/// Must exceed the default intent log, or the default image has no room for data.
const DEFAULT_SIZE: u64 = 256 << 20;
const DEFAULT_BLOCK_SIZE: u32 = 4096;
const DEFAULT_LOG_SIZE: u64 = 128 << 20;

#[derive(Debug)]
struct Args {
    image: PathBuf,
    size: u64,
    block_size: u32,
    log_size: u64,
    checksum: ChecksumAlgorithm,
    force: bool,
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("tpt-filesystem-mkfs: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run<I: Iterator<Item = String>>(args: I) -> Result<(), String> {
    let args = parse_args(args)?;
    if args.image.exists() && !args.force {
        return Err(format!(
            "{} already exists (use --force to overwrite)",
            args.image.display()
        ));
    }

    let log_blocks = args.log_size.div_ceil(u64::from(args.block_size));
    let log_blocks = u32::try_from(log_blocks).map_err(|_| "log size is too large".to_string())?;
    let mut dev = FileDevice::create(&args.image, args.size)
        .map_err(|e| format!("cannot create {}: {e}", args.image.display()))?;

    let now = now_ns();
    let opts = FormatOptions {
        block_size: args.block_size,
        uuid: random_array(),
        dir_hash_key: random_array(),
        creation_time: now,
        log_blocks,
    };
    format_with_checksum(&mut dev, &opts, args.checksum)
        .map_err(|e| format!("format failed: {e}"))?;

    let mut volume = Volume::open(dev).map_err(|e| format!("cannot mount new image: {e}"))?;
    volume
        .create_root(now)
        .map_err(|e| format!("cannot create root directory: {e}"))?;

    println!(
        "formatted {}: {} bytes, block size {}, intent log {} blocks",
        args.image.display(),
        args.size,
        args.block_size,
        log_blocks
    );
    Ok(())
}

fn parse_args<I: Iterator<Item = String>>(mut args: I) -> Result<Args, String> {
    let mut image = None;
    let mut parsed = Args {
        image: PathBuf::new(),
        size: DEFAULT_SIZE,
        block_size: DEFAULT_BLOCK_SIZE,
        log_size: DEFAULT_LOG_SIZE,
        checksum: ChecksumAlgorithm::Crc32c,
        force: false,
    };

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--size" => parsed.size = parse_size(&value(&mut args, &arg)?)?,
            "--checksum" => {
                parsed.checksum = match value(&mut args, &arg)?.as_str() {
                    "crc32c" => ChecksumAlgorithm::Crc32c,
                    "sha256" => ChecksumAlgorithm::Sha256,
                    other => return Err(format!("unknown checksum {other}\n{USAGE}")),
                };
            }
            "--block-size" => {
                parsed.block_size = u32::try_from(parse_size(&value(&mut args, &arg)?)?)
                    .map_err(|_| "block size is too large".to_string())?;
            }
            "--log-size" => parsed.log_size = parse_size(&value(&mut args, &arg)?)?,
            "--force" => parsed.force = true,
            "-h" | "--help" => return Err(USAGE.to_string()),
            option if option.starts_with("--") => {
                return Err(format!("unknown option {option}\n{USAGE}"));
            }
            path => {
                if image.is_some() {
                    return Err(format!("only one image path may be given\n{USAGE}"));
                }
                image = Some(PathBuf::from(path));
            }
        }
    }

    parsed.image = image.ok_or_else(|| USAGE.to_string())?;
    Ok(parsed)
}

fn value<I: Iterator<Item = String>>(args: &mut I, option: &str) -> Result<String, String> {
    args.next().ok_or_else(|| format!("{option} needs a value"))
}

/// Parses a byte count with an optional `K`, `M`, or `G` suffix.
fn parse_size(text: &str) -> Result<u64, String> {
    let (digits, shift) = match text.as_bytes().last() {
        Some(b'K' | b'k') => (&text[..text.len() - 1], 10),
        Some(b'M' | b'm') => (&text[..text.len() - 1], 20),
        Some(b'G' | b'g') => (&text[..text.len() - 1], 30),
        _ => (text, 0),
    };
    let count: u64 = digits.parse().map_err(|_| format!("invalid size {text}"))?;
    count
        .checked_mul(1 << shift)
        .ok_or_else(|| format!("size {text} is too large"))
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Fills an array from the process's random hash seed.
///
/// This is not a cryptographic RNG. It is used for the UUID and the directory hash key.
/// Switch to the OS CSPRNG once a `getrandom` dependency has been audited.
fn random_array<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_usize(i);
        let bytes = hasher.finish().to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_accept_suffixes() {
        assert_eq!(parse_size("512"), Ok(512));
        assert_eq!(parse_size("4K"), Ok(4096));
        assert_eq!(parse_size("2m"), Ok(2 << 20));
        assert_eq!(parse_size("1G"), Ok(1 << 30));
        assert!(parse_size("ten").is_err());
        assert!(parse_size("99999999999999999999G").is_err());
    }

    #[test]
    fn random_arrays_are_not_constant() {
        let a: [u8; 32] = random_array();
        let b: [u8; 32] = random_array();
        assert_ne!(a, b);
    }
}
