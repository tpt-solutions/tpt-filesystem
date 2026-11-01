// SPDX-License-Identifier: MIT OR Apache-2.0
//! Block device abstraction (SPEC.md section 16, `block.rs`).
//!
//! Devices are byte-addressed. Block-granular addressing is layered on top by the
//! allocator and tree code.

use alloc::vec::Vec;

use crate::error::{Error, Result};

/// A byte-addressable storage device.
pub trait BlockDevice {
    /// Total size of the device in bytes.
    fn size_bytes(&self) -> u64;

    /// Reads exactly `buf.len()` bytes starting at `offset`.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()>;

    /// Writes all of `buf` starting at `offset`.
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<()>;

    /// Makes all previously completed writes durable.
    fn flush(&mut self) -> Result<()>;
}

/// Verifies that `[offset, offset + len)` lies within a device of `size` bytes.
pub(crate) fn check_range(size: u64, offset: u64, len: usize) -> Result<()> {
    let end = offset.checked_add(len as u64).ok_or(Error::OutOfBounds)?;
    if end > size {
        Err(Error::OutOfBounds)
    } else {
        Ok(())
    }
}

/// In-memory, zero-filled block device for tests and tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemDevice {
    data: Vec<u8>,
}

impl MemDevice {
    /// Creates a zero-filled device of `size_bytes` bytes.
    pub fn new(size_bytes: usize) -> Self {
        Self {
            data: alloc::vec![0; size_bytes],
        }
    }
}

impl BlockDevice for MemDevice {
    fn size_bytes(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        check_range(self.size_bytes(), offset, buf.len())?;
        let start = offset as usize;
        buf.copy_from_slice(&self.data[start..start + buf.len()]);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<()> {
        check_range(self.size_bytes(), offset, buf.len())?;
        let start = offset as usize;
        self.data[start..start + buf.len()].copy_from_slice(buf);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// File-backed block device (an image file or a block device node).
#[cfg(feature = "std")]
#[derive(Debug)]
pub struct FileDevice {
    file: std::fs::File,
    size: u64,
}

#[cfg(feature = "std")]
impl FileDevice {
    /// Opens an existing image or device for read and write.
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Self> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|_| Error::Io)?;
        let size = file.metadata().map_err(|_| Error::Io)?.len();
        Ok(Self { file, size })
    }

    /// Creates (or truncates) an image file of `size_bytes` bytes.
    pub fn create(path: impl AsRef<std::path::Path>, size_bytes: u64) -> Result<Self> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .map_err(|_| Error::Io)?;
        file.set_len(size_bytes).map_err(|_| Error::Io)?;
        Ok(Self {
            file,
            size: size_bytes,
        })
    }
}

#[cfg(feature = "std")]
impl BlockDevice for FileDevice {
    fn size_bytes(&self) -> u64 {
        self.size
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        check_range(self.size, offset, buf.len())?;
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|_| Error::Io)?;
        self.file.read_exact(buf).map_err(|_| Error::Io)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        check_range(self.size, offset, buf.len())?;
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|_| Error::Io)?;
        self.file.write_all(buf).map_err(|_| Error::Io)
    }

    fn flush(&mut self) -> Result<()> {
        self.file.sync_data().map_err(|_| Error::Io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_device_round_trips_bytes() {
        let mut dev = MemDevice::new(64);
        dev.write_at(10, b"hello").unwrap();
        let mut out = [0u8; 5];
        dev.read_at(10, &mut out).unwrap();
        assert_eq!(&out, b"hello");
    }

    #[test]
    fn mem_device_rejects_out_of_range_access() {
        let mut dev = MemDevice::new(16);
        assert_eq!(dev.write_at(12, &[0; 8]), Err(Error::OutOfBounds));
        let mut out = [0u8; 4];
        assert_eq!(dev.read_at(u64::MAX, &mut out), Err(Error::OutOfBounds));
    }
}
