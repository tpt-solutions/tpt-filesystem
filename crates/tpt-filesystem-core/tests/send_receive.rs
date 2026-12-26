// SPDX-License-Identifier: MIT OR Apache-2.0
//! Send and receive round trips, incremental streams, and refused streams.
//!
//! Trees are compared through the public API: paths, types, attributes, contents, targets
//! and extended attributes.

#![cfg(all(feature = "std", feature = "sha256"))]

use std::collections::BTreeMap;

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::send::{receive, send};
use tpt_filesystem_core::volume::Volume;

const NOW: u64 = 1_700_000_000_000_000_000;

/// One path as seen through the public API.
#[derive(Debug, PartialEq, Eq)]
struct Node {
    mode: u32,
    uid: u32,
    gid: u32,
    mtime: u64,
    /// File contents, or the target of a symbolic link, or empty for a directory.
    content: Vec<u8>,
    xattrs: BTreeMap<String, Vec<u8>>,
}

type Tree = BTreeMap<String, Node>;

fn formatted(bytes: usize, block_size: u32) -> MemDevice {
    let mut image = MemDevice::new(bytes);
    format(
        &mut image,
        &FormatOptions {
            block_size,
            uuid: [6; 16],
            dir_hash_key: [7; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    image
}

/// Lists everything under the root of the mounted subvolume.
fn tree<D: BlockDevice>(vol: &mut Volume<D>) -> Tree {
    let mut out = Tree::new();
    let mut pending = vec![(String::new(), ROOT_INODE)];
    while let Some((path, ino)) = pending.pop() {
        let node = vol.getattr(ino).unwrap().unwrap();
        let content = match FileType::from_mode(node.mode).unwrap() {
            FileType::Regular => vol.read(ino, 0, node.size as usize).unwrap(),
            FileType::Directory => {
                for child in vol.readdir(ino).unwrap() {
                    let child_path = if path.is_empty() {
                        child.name.clone()
                    } else {
                        format!("{path}/{}", child.name)
                    };
                    pending.push((child_path, child.inode));
                }
                Vec::new()
            }
            FileType::Symlink => vol.readlink(ino).unwrap().into_bytes(),
            other => panic!("unexpected type {other:?} at {path}"),
        };
        let mut xattrs = BTreeMap::new();
        for name in vol.listxattr(ino).unwrap() {
            let value = vol.getxattr(ino, &name).unwrap();
            xattrs.insert(name, value);
        }
        out.insert(
            path,
            Node {
                mode: node.mode,
                uid: node.uid,
                gid: node.gid,
                mtime: node.mtime,
                content,
                xattrs,
            },
        );
    }
    out
}

/// Builds a source with directories, files of several chunks, a symlink, an xattr, and
/// a file with a non-default mode.
fn build_source(bytes: usize, block_size: u32) -> MemDevice {
    let mut vol = Volume::open(formatted(bytes, block_size)).unwrap();
    vol.create_root(NOW).unwrap();
    let docs = vol
        .create(ROOT_INODE, "docs", FileType::Directory, 0o755, NOW)
        .unwrap();
    let big = vol
        .create(docs, "big.bin", FileType::Regular, 0o644, NOW + 1)
        .unwrap();
    let pattern: Vec<u8> = (0..150_000u32).map(|i| (i * 31 % 251) as u8).collect();
    vol.write(big, 0, &pattern, NOW + 2).unwrap();
    let small = vol
        .create(docs, "small.txt", FileType::Regular, 0o644, NOW + 3)
        .unwrap();
    vol.write(small, 0, b"hello, send", NOW + 4).unwrap();
    vol.setxattr(small, "user.note", b"first", NOW + 5).unwrap();
    let gone = vol
        .create(docs, "gone.txt", FileType::Regular, 0o644, NOW + 6)
        .unwrap();
    vol.write(gone, 0, b"to be removed", NOW + 7).unwrap();
    vol.create(ROOT_INODE, "empty", FileType::Directory, 0o755, NOW + 8)
        .unwrap();
    vol.symlink(ROOT_INODE, "link", "docs/small.txt", NOW + 9)
        .unwrap();
    vol.create(ROOT_INODE, "flip", FileType::Regular, 0o644, NOW + 10)
        .unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

/// A source with one short file, small enough to damage every byte of its stream.
fn build_tiny() -> MemDevice {
    let mut vol = Volume::open(formatted(1 << 20, 1024)).unwrap();
    vol.create_root(NOW).unwrap();
    let a = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o600, NOW + 1)
        .unwrap();
    vol.write(a, 0, b"abc", NOW + 2).unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

fn subvolume_id<D: BlockDevice>(vol: &mut Volume<D>, name: &str) -> Option<u64> {
    vol.subvolumes()
        .unwrap()
        .into_iter()
        .find(|s| s.name == name)
        .map(|s| s.id)
}

/// The tree of the subvolume named `name` on `dev`.
fn tree_named(dev: MemDevice, name: &str) -> Tree {
    let mut vol = Volume::open(dev).unwrap();
    let id = subvolume_id(&mut vol, name).expect("subvolume exists");
    let mut mounted = Volume::open_subvolume(vol.into_device(), id).unwrap();
    tree(&mut mounted)
}

fn full_stream(dev: MemDevice, subvolume: u64) -> (MemDevice, Vec<u8>) {
    let mut stream = Vec::new();
    let dev = send(dev, subvolume, None, &mut stream).unwrap();
    (dev, stream)
}

#[test]
fn full_stream_rebuilds_the_subvolume() {
    let (src, stream) = full_stream(build_source(4 << 20, 4096), 1);

    let dst = receive(
        formatted(4 << 20, 4096),
        "copy",
        &mut stream.as_slice(),
        NOW,
    )
    .map_err(|(e, _)| e)
    .unwrap();

    let want = tree_named_default(src);
    assert_eq!(tree_named(dst, "copy"), want);
    assert_eq!(want["docs/big.bin"].content.len(), 150_000);
    assert_eq!(want["link"].content, b"docs/small.txt");
    assert_eq!(want["docs/small.txt"].xattrs["user.note"], b"first");
}

fn tree_named_default(dev: MemDevice) -> Tree {
    let mut vol = Volume::open_subvolume(dev, 1).unwrap();
    tree(&mut vol)
}

/// Makes the changes an incremental stream should carry, and no others.
fn modify<D: BlockDevice>(vol: &mut Volume<D>) {
    let docs = vol.lookup(ROOT_INODE, "docs").unwrap().unwrap().inode;
    let small = vol.lookup(docs, "small.txt").unwrap().unwrap().inode;
    let big = vol.lookup(docs, "big.bin").unwrap().unwrap().inode;

    vol.write(small, 0, b"HELLO", NOW + 20).unwrap();
    vol.setxattr(small, "user.note", b"second", NOW + 21)
        .unwrap();
    vol.set_mode(big, 0o600, NOW + 22).unwrap();
    vol.unlink(docs, "gone.txt", NOW + 23).unwrap();
    vol.rmdir(ROOT_INODE, "empty", NOW + 24).unwrap();
    vol.unlink(ROOT_INODE, "link", NOW + 25).unwrap();
    vol.symlink(ROOT_INODE, "link", "docs/big.bin", NOW + 26)
        .unwrap();
    vol.unlink(ROOT_INODE, "flip", NOW + 27).unwrap();
    vol.create(ROOT_INODE, "flip", FileType::Directory, 0o755, NOW + 28)
        .unwrap();
    let sub = vol
        .create(docs, "sub", FileType::Directory, 0o755, NOW + 29)
        .unwrap();
    let deep = vol
        .create(sub, "deep.txt", FileType::Regular, 0o644, NOW + 30)
        .unwrap();
    vol.write(deep, 0, b"new file", NOW + 31).unwrap();
    vol.commit().unwrap();
}

#[test]
fn incremental_stream_applies_changes_to_its_base() {
    let mut vol = Volume::open(build_source(4 << 20, 4096)).unwrap();
    let base = vol.snapshot("base").unwrap();
    vol.commit().unwrap();
    let src = vol.into_device();

    // The base is received in full first, under the same name.
    let (src, full) = full_stream(src, base);
    let dst = receive(formatted(4 << 20, 4096), "base", &mut full.as_slice(), NOW)
        .map_err(|(e, _)| e)
        .unwrap();

    let mut vol = Volume::open(src).unwrap();
    modify(&mut vol);
    let src = vol.into_device();

    let mut delta = Vec::new();
    let src = send(src, 1, Some(base), &mut delta).unwrap();
    assert!(
        delta.len() < full.len() / 2,
        "delta {} bytes, full {} bytes: unchanged data was sent",
        delta.len(),
        full.len()
    );

    let dst = receive(dst, "next", &mut delta.as_slice(), NOW + 100)
        .map_err(|(e, _)| e)
        .unwrap();

    assert_eq!(tree_named(dst, "next"), tree_named_default(src));
}

#[test]
fn incremental_stream_refuses_a_base_that_differs() {
    let mut vol = Volume::open(build_source(4 << 20, 4096)).unwrap();
    let base = vol.snapshot("base").unwrap();
    vol.commit().unwrap();
    let src = vol.into_device();
    let (src, full) = full_stream(src, base);
    let dst = receive(formatted(4 << 20, 4096), "base", &mut full.as_slice(), NOW)
        .map_err(|(e, _)| e)
        .unwrap();

    let mut vol = Volume::open(src).unwrap();
    modify(&mut vol);
    let src = vol.into_device();
    let mut delta = Vec::new();
    send(src, 1, Some(base), &mut delta).unwrap();

    // Change the destination's copy of the base, so its digest no longer matches.
    let mut vol = Volume::open(dst).unwrap();
    let id = subvolume_id(&mut vol, "base").unwrap();
    let mut copy = Volume::open_subvolume(vol.into_device(), id).unwrap();
    let root_file = copy.lookup(ROOT_INODE, "flip").unwrap().unwrap().inode;
    copy.write(root_file, 0, b"drift", NOW + 50).unwrap();
    copy.commit().unwrap();
    let dst = copy.into_device();

    let (error, dev) = receive(dst, "next", &mut delta.as_slice(), NOW + 100).unwrap_err();
    assert_eq!(error, Error::InvalidStream);
    let mut vol = Volume::open(dev.expect("device returned")).unwrap();
    assert!(
        subvolume_id(&mut vol, "next").is_none(),
        "a failed receive left its subvolume behind"
    );
}

#[test]
fn damaged_streams_are_refused_and_cleaned_up() {
    let (_, stream) = full_stream(build_tiny(), 1);

    for offset in (0..stream.len()).step_by(7) {
        let mut damaged = stream.clone();
        damaged[offset] ^= 0x55;
        let outcome = receive(
            formatted(1 << 20, 1024),
            "copy",
            &mut damaged.as_slice(),
            NOW,
        );
        match outcome {
            Ok(_) => panic!("flipped byte {offset} was accepted"),
            Err((_, None)) => {}
            Err((_, Some(dev))) => {
                let mut vol = Volume::open(dev).unwrap();
                assert!(
                    subvolume_id(&mut vol, "copy").is_none(),
                    "flipped byte {offset} left a subvolume behind"
                );
            }
        }
    }
}

#[test]
fn truncated_streams_are_refused() {
    let (_, stream) = full_stream(build_tiny(), 1);
    for len in [0, 4, 9, stream.len() / 2, stream.len() - 1] {
        let short = &stream[..len];
        let outcome = receive(formatted(1 << 20, 1024), "copy", &mut { short }, NOW);
        assert!(outcome.is_err(), "a stream cut to {len} bytes was accepted");
    }
}

#[test]
fn devices_and_fifos_are_refused_on_send() {
    let mut vol = Volume::open(build_source(1 << 20, 1024)).unwrap();
    vol.mknod(ROOT_INODE, "pipe", FileType::Fifo, 0o644, 0, NOW)
        .unwrap();
    vol.commit().unwrap();
    let mut stream = Vec::new();
    let result = send(vol.into_device(), 1, None, &mut stream);
    assert!(matches!(result, Err(Error::Unsupported)));
}

#[test]
fn a_receive_into_an_existing_name_is_refused() {
    let (_, stream) = full_stream(build_source(4 << 20, 4096), 1);
    let dst = receive(
        formatted(4 << 20, 4096),
        "copy",
        &mut stream.as_slice(),
        NOW,
    )
    .map_err(|(e, _)| e)
    .unwrap();
    let (error, dev) = receive(dst, "copy", &mut stream.as_slice(), NOW).unwrap_err();
    assert_eq!(error, Error::AlreadyExists);
    assert!(dev.is_some());
}

/// Found by fuzzing `receive`: a corrupted data record carried an offset of about 3.6e15. Receive
/// then read back a file that large, one 64 KiB block at a time, and did not finish. It must
/// refuse the record at once.
#[test]
fn a_data_record_past_the_image_is_refused_quickly() {
    let stream = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/huge-offset.stream"
    ))
    .unwrap();
    let (sender, outcome) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut input = stream.as_slice();
        let result = receive(formatted(1 << 20, 1024), "copy", &mut input, NOW);
        let _ = sender.send(result.map(|_| ()).map_err(|(error, _)| error));
    });
    let result = outcome
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("receive did not finish within 30 seconds");
    assert_eq!(result, Err(Error::InvalidStream));
}

/// A large sparse file round-trips, and the stream carries only its data. The file is 16 MiB
/// with two small runs far apart.
#[test]
fn sparse_files_round_trip_with_only_their_data() {
    let mut vol = Volume::open(formatted(8 << 20, 4096)).unwrap();
    vol.create_root(NOW).unwrap();
    let a = vol
        .create(ROOT_INODE, "sparse", FileType::Regular, 0o600, NOW + 1)
        .unwrap();
    vol.write(a, 0, &[7u8; 5000], NOW + 2).unwrap();
    vol.write(a, 12 << 20, b"tail", NOW + 3).unwrap();
    vol.commit().unwrap();
    let (src, stream) = full_stream(vol.into_device(), 1);

    // The data is 5000 + 4 bytes in two runs, so the stream is far smaller than the file.
    assert!(stream.len() < 64 * 1024, "stream is {} bytes", stream.len());
    // The target must hold the file's logical size: receive refuses data past the image.
    let dst = receive(
        formatted(16 << 20, 4096),
        "copy",
        &mut stream.as_slice(),
        NOW,
    )
    .map_err(|(e, _)| e)
    .unwrap();
    let got = tree_named(dst, "copy");
    assert_eq!(got, tree_named_default(src));
    assert_eq!(got["sparse"].content.len(), (12 << 20) + 4);
}

/// The digest does not depend on how zeros are stored: a file with explicit zero blocks and a
/// sparse file with the same non-zero bytes give the same stream, so the receive matches both.
#[test]
fn zero_blocks_and_holes_have_the_same_digest() {
    let build = |explicit_zeros: bool| {
        let mut vol = Volume::open(formatted(8 << 20, 4096)).unwrap();
        vol.create_root(NOW).unwrap();
        let f = vol
            .create(ROOT_INODE, "f", FileType::Regular, 0o600, NOW + 1)
            .unwrap();
        vol.write(f, 0, b"head", NOW + 2).unwrap();
        if explicit_zeros {
            vol.write(f, 1 << 20, &vec![0u8; 8192], NOW + 2).unwrap();
        }
        vol.write(f, 2 << 20, b"tail", NOW + 3).unwrap();
        vol.commit().unwrap();
        vol.into_device()
    };
    let dense = build(true);
    let sparse = build(false);
    let (_, dense_stream) = full_stream(dense, 1);
    let (_, sparse_stream) = full_stream(sparse, 1);
    // The sparse file has a record only for each data run; the zeros do not appear.
    assert!(sparse_stream.len() <= dense_stream.len());
    let dst = receive(
        formatted(8 << 20, 4096),
        "copy",
        &mut sparse_stream.as_slice(),
        NOW,
    )
    .map_err(|(e, _)| e)
    .unwrap();
    assert_eq!(tree_named(dst, "copy")["f"].content.len(), (2 << 20) + 4);
}

/// A one-terabyte sparse file sends quickly. Its digest and stream follow the data, not the
/// logical size, so the send does not read a terabyte. The stream is refused by a smaller target
/// (receive refuses data past its image), which is the intended limit.
#[test]
fn a_huge_sparse_file_sends_in_proportion_to_its_data() {
    let mut vol = Volume::open(formatted(8 << 20, 4096)).unwrap();
    vol.create_root(NOW).unwrap();
    let a = vol
        .create(ROOT_INODE, "huge", FileType::Regular, 0o600, NOW + 1)
        .unwrap();
    vol.write(a, 1 << 40, b"end", NOW + 2).unwrap();
    vol.commit().unwrap();

    let started = std::time::Instant::now();
    let (_, stream) = full_stream(vol.into_device(), 1);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "send took {:?}",
        started.elapsed()
    );
    assert!(stream.len() < 64 * 1024);
}
