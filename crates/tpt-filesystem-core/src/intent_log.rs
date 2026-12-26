// SPDX-License-Identifier: MIT OR Apache-2.0
//! Write-ahead intent log (SPEC.md section 5, Appendix B13).
//!
//! `BlockStore::sync` appends the node images written since the last checkpoint, then a
//! commit record, then flushes. A checkpoint (a superblock commit) makes the log
//! redundant, and the log is then reset. On mount, committed transactions built on the
//! current superblock are replayed.
//!
//! Layout: a 48-byte header, then records. Each record has a 64-byte header followed by
//! its data, padded to 8 bytes. Records are checksummed with the filesystem's checksum
//! algorithm. The log is linear. When it is full, the store checkpoints instead of
//! wrapping around.

use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::checksum::ChecksumAlgorithm;
use crate::error::{Error, Result};
use crate::layout::{INTLOG_MAGIC, get_u32, get_u64, put_u32, put_u64};

const HEADER_LEN: u64 = 48;
const RECORD_HEADER: usize = 64;
const TYPE_NODE: u32 = 1;
const TYPE_COMMIT: u32 = 2;

/// Smallest usable log: the header plus room for two empty-data records.
pub const MIN_CAPACITY: u64 = HEADER_LEN + 2 * RECORD_HEADER as u64;

const LOG_START_SEQ: usize = 8;
const LOG_END_SEQ: usize = 16;
const LOG_ALG: usize = 40;

/// Bytes a record with `data_len` bytes of data occupies in the log.
pub fn record_len(data_len: usize) -> usize {
    RECORD_HEADER + data_len.next_multiple_of(8)
}

/// A committed transaction read back from the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedTxn {
    /// Log sequence number of the transaction.
    pub seq: u64,
    /// Superblock sequence the transaction was built on.
    pub base_seq: u64,
    /// Root tree block after the transaction.
    pub root: u64,
    /// Node images to write, as `(block, image)` pairs in log order.
    pub nodes: Vec<(u64, Vec<u8>)>,
}

/// Intent log occupying a fixed byte range of the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentLog {
    offset: u64,
    capacity: u64,
    used: u64,
    next_seq: u64,
    alg: ChecksumAlgorithm,
}

impl IntentLog {
    /// Initializes an empty log at byte `offset`. Sequence numbers start at `start_seq`.
    ///
    /// Returns [`Error::LogTooSmall`] if `capacity` is below [`MIN_CAPACITY`].
    pub fn format<D: BlockDevice>(
        dev: &mut D,
        offset: u64,
        capacity: u64,
        alg: ChecksumAlgorithm,
        start_seq: u64,
    ) -> Result<Self> {
        if capacity < MIN_CAPACITY {
            return Err(Error::LogTooSmall);
        }
        let log = Self {
            offset,
            capacity,
            used: 0,
            next_seq: start_seq,
            alg,
        };
        log.write_header(dev)?;
        Ok(log)
    }

    /// Opens the log at `offset` and scans it for committed transactions.
    ///
    /// The third value is true when the header was damaged. The log is then discarded: the
    /// list of transactions is empty and the log is reinitialized. Changes that were only in
    /// the log are lost in that case, so the caller should report it.
    pub fn open<D: BlockDevice>(
        dev: &mut D,
        offset: u64,
        capacity: u64,
        alg: ChecksumAlgorithm,
    ) -> Result<(Self, Vec<LoggedTxn>, bool)> {
        let mut header = [0u8; HEADER_LEN as usize];
        dev.read_at(offset, &mut header)?;
        if get_u64(&header, 0) != INTLOG_MAGIC || get_u32(&header, LOG_ALG) != alg as u32 {
            let log = Self::format(dev, offset, capacity, alg, 0)?;
            return Ok((log, Vec::new(), true));
        }

        let start_seq = get_u64(&header, LOG_START_SEQ);
        let scan = scan(dev, offset, capacity, alg, start_seq)?;
        let log = Self {
            offset,
            capacity,
            used: scan.used,
            next_seq: scan.last_seq.map_or(start_seq, |seq| seq + 1),
            alg,
        };
        Ok((log, scan.txns, false))
    }

    /// Returns true if `bytes` more can be appended without a checkpoint.
    pub fn has_room(&self, bytes: u64) -> bool {
        self.used + bytes <= self.capacity - HEADER_LEN
    }

    /// Returns the sequence number the next transaction will use.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// Reserves and returns the next transaction sequence number.
    pub fn allocate_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    /// Byte offset just past the last appended record.
    #[cfg(test)]
    pub fn end_offset(&self) -> u64 {
        self.offset + HEADER_LEN + self.used
    }

    /// Appends a node image destined for block `target`.
    pub fn append_node<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        seq: u64,
        target: u64,
        image: &[u8],
    ) -> Result<()> {
        let record = encode_record(seq, TYPE_NODE, target, image, self.alg)?;
        self.append(dev, &record)
    }

    /// Appends a commit record that makes transaction `seq` durable.
    ///
    /// `root` is the root tree block after the transaction, and `base_seq` is the
    /// superblock sequence it was built on.
    pub fn append_commit<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        seq: u64,
        root: u64,
        base_seq: u64,
    ) -> Result<()> {
        let record = encode_record(seq, TYPE_COMMIT, root, &base_seq.to_le_bytes(), self.alg)?;
        self.append(dev, &record)
    }

    /// Empties the log, keeping `next_seq` so old records can never be mistaken for new.
    pub fn reset<D: BlockDevice>(&mut self, dev: &mut D) -> Result<()> {
        self.used = 0;
        self.write_header(dev)
    }

    fn append<D: BlockDevice>(&mut self, dev: &mut D, bytes: &[u8]) -> Result<()> {
        if !self.has_room(bytes.len() as u64) {
            return Err(Error::LogFull);
        }
        dev.write_at(self.offset + HEADER_LEN + self.used, bytes)?;
        self.used += bytes.len() as u64;
        Ok(())
    }

    fn write_header<D: BlockDevice>(&self, dev: &mut D) -> Result<()> {
        let mut header = [0u8; HEADER_LEN as usize];
        put_u64(&mut header, 0, INTLOG_MAGIC);
        put_u64(&mut header, LOG_START_SEQ, self.next_seq);
        put_u64(&mut header, LOG_END_SEQ, self.next_seq);
        put_u32(&mut header, LOG_ALG, self.alg as u32);
        dev.write_at(self.offset, &header)?;
        // Invalidate the first record slot so the scan stops immediately.
        dev.write_at(self.offset + HEADER_LEN, &[0u8; RECORD_HEADER])
    }
}

struct Scan {
    txns: Vec<LoggedTxn>,
    used: u64,
    last_seq: Option<u64>,
}

struct Record {
    seq: u64,
    kind: u32,
    target: u64,
    data: Vec<u8>,
}

/// Reads records until the first invalid one, collecting committed transactions.
///
/// A record is invalid if it is truncated, fails its checksum, has an unknown type or
/// a malformed commit, is older than `start_seq`, or goes backwards in sequence. Node
/// images without a following commit record are dropped.
fn scan<D: BlockDevice>(
    dev: &mut D,
    offset: u64,
    capacity: u64,
    alg: ChecksumAlgorithm,
    start_seq: u64,
) -> Result<Scan> {
    let mut txns = Vec::new();
    let mut pos = HEADER_LEN;
    let mut last_seq: Option<u64> = None;
    let mut batch: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut batch_seq: Option<u64> = None;

    loop {
        if pos + RECORD_HEADER as u64 > capacity {
            break;
        }
        let mut head = [0u8; RECORD_HEADER];
        dev.read_at(offset + pos, &mut head)?;
        let data_len = get_u32(&head, 24) as usize;
        let total = record_len(data_len);
        if pos + total as u64 > capacity {
            break;
        }
        let mut bytes = alloc::vec![0u8; total];
        dev.read_at(offset + pos, &mut bytes)?;
        let Some(record) = parse_record(&bytes, data_len, alg) else {
            break;
        };
        if record.seq < start_seq || last_seq.is_some_and(|last| record.seq < last) {
            break;
        }

        match record.kind {
            TYPE_NODE => {
                if batch_seq != Some(record.seq) {
                    batch.clear();
                    batch_seq = Some(record.seq);
                }
                batch.push((record.target, record.data));
            }
            _ => {
                let nodes = if batch_seq == Some(record.seq) {
                    core::mem::take(&mut batch)
                } else {
                    Vec::new()
                };
                batch_seq = None;
                let base_seq = get_u64(&record.data, 0);
                txns.push(LoggedTxn {
                    seq: record.seq,
                    base_seq,
                    root: record.target,
                    nodes,
                });
            }
        }
        last_seq = Some(record.seq);
        pos += total as u64;
    }

    Ok(Scan {
        txns,
        used: pos,
        last_seq,
    })
}

fn parse_record(bytes: &[u8], data_len: usize, alg: ChecksumAlgorithm) -> Option<Record> {
    let kind = get_u32(bytes, 8);
    match kind {
        TYPE_NODE => {}
        TYPE_COMMIT if data_len == 8 => {}
        _ => return None,
    }
    let mut stored = [0u8; 32];
    stored.copy_from_slice(&bytes[32..64]);
    let mut zeroed = bytes.to_vec();
    zeroed[32..64].fill(0);
    alg.verify(&zeroed, &stored).ok()?;
    Some(Record {
        seq: get_u64(bytes, 0),
        kind,
        target: get_u64(bytes, 16),
        data: bytes[RECORD_HEADER..RECORD_HEADER + data_len].to_vec(),
    })
}

fn encode_record(
    seq: u64,
    kind: u32,
    target: u64,
    data: &[u8],
    alg: ChecksumAlgorithm,
) -> Result<Vec<u8>> {
    let mut bytes = alloc::vec![0u8; record_len(data.len())];
    put_u64(&mut bytes, 0, seq);
    put_u32(&mut bytes, 8, kind);
    put_u32(&mut bytes, 12, u32::from(kind == TYPE_NODE));
    put_u64(&mut bytes, 16, target);
    put_u32(&mut bytes, 24, data.len() as u32);
    bytes[RECORD_HEADER..RECORD_HEADER + data.len()].copy_from_slice(data);
    let checksum = alg.checksum_field(&bytes)?;
    bytes[32..64].copy_from_slice(&checksum);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MemDevice;

    #[test]
    fn record_fields_sit_at_their_on_disk_offsets() {
        let alg = ChecksumAlgorithm::Crc32c;
        let data = [0xEEu8; 5];
        let bytes = encode_record(0x0102, TYPE_COMMIT, 0x0304, &data, alg).unwrap();
        assert_eq!(
            bytes.len(),
            record_len(data.len()),
            "padded to a multiple of 8"
        );
        assert_eq!(&bytes[0..8], &0x0102u64.to_le_bytes(), "sequence at 0");
        assert_eq!(&bytes[8..12], &TYPE_COMMIT.to_le_bytes(), "kind at 8");
        assert_eq!(
            &bytes[12..16],
            &[0, 0, 0, 0],
            "node flag at 12 is zero for commits"
        );
        assert_eq!(&bytes[16..24], &0x0304u64.to_le_bytes(), "target at 16");
        assert_eq!(&bytes[24..28], &5u32.to_le_bytes(), "data length at 24");
        assert_eq!(
            &bytes[28..32],
            &[0; 4],
            "bytes 28..32 are reserved and zero"
        );
        assert_eq!(
            &bytes[RECORD_HEADER..RECORD_HEADER + 5],
            &data,
            "data follows the 64-byte header"
        );

        let node = encode_record(1, TYPE_NODE, 2, &data, alg).unwrap();
        assert_eq!(
            &node[12..16],
            &1u32.to_le_bytes(),
            "node flag at 12 is set for nodes"
        );
    }

    #[test]
    fn record_round_trips_and_detects_corruption() {
        let alg = ChecksumAlgorithm::Crc32c;
        let bytes = encode_record(7, TYPE_NODE, 42, &[9u8; 13], alg).unwrap();
        assert_eq!(bytes.len(), record_len(13));
        let record = parse_record(&bytes, 13, alg).unwrap();
        assert_eq!((record.seq, record.kind, record.target), (7, TYPE_NODE, 42));
        assert_eq!(record.data, [9u8; 13]);

        let mut damaged = bytes.clone();
        damaged[70] ^= 1;
        assert!(parse_record(&damaged, 13, alg).is_none());
    }

    #[test]
    fn scan_keeps_only_committed_transactions() {
        let alg = ChecksumAlgorithm::Crc32c;
        let mut dev = MemDevice::new(4096);
        let mut log = IntentLog::format(&mut dev, 0, 2048, alg, 1).unwrap();

        let seq = log.allocate_seq();
        log.append_node(&mut dev, seq, 30, &[1u8; 64]).unwrap();
        log.append_commit(&mut dev, seq, 30, 5).unwrap();

        // An uncommitted batch at the tail must be ignored.
        let seq = log.allocate_seq();
        log.append_node(&mut dev, seq, 31, &[2u8; 64]).unwrap();

        let (reopened, txns, discarded) = IntentLog::open(&mut dev, 0, 2048, alg).unwrap();
        assert!(!discarded);
        assert_eq!(txns.len(), 1);
        assert_eq!(txns[0].base_seq, 5);
        assert_eq!(txns[0].root, 30);
        assert_eq!(txns[0].nodes, [(30, [1u8; 64].to_vec())]);
        assert_eq!(reopened.next_seq(), 3);
    }

    #[test]
    fn too_small_capacity_is_rejected() {
        let mut dev = MemDevice::new(4096);
        assert_eq!(
            IntentLog::format(&mut dev, 0, MIN_CAPACITY - 1, ChecksumAlgorithm::Crc32c, 1),
            Err(Error::LogTooSmall)
        );
    }

    #[test]
    fn reset_hides_old_records() {
        let alg = ChecksumAlgorithm::Crc32c;
        let mut dev = MemDevice::new(4096);
        let mut log = IntentLog::format(&mut dev, 0, 2048, alg, 1).unwrap();
        let seq = log.allocate_seq();
        log.append_commit(&mut dev, seq, 12, 0).unwrap();
        log.reset(&mut dev).unwrap();

        let (_, txns, discarded) = IntentLog::open(&mut dev, 0, 2048, alg).unwrap();
        assert!(txns.is_empty());
        assert!(!discarded, "a reset log is intact, not damaged");
    }

    #[test]
    fn damaged_header_is_reported_as_discarded() {
        let alg = ChecksumAlgorithm::Crc32c;
        let mut dev = MemDevice::new(4096);
        IntentLog::format(&mut dev, 0, 2048, alg, 1).unwrap();
        dev.write_at(0, &[0u8; 8]).unwrap();

        let (_, txns, discarded) = IntentLog::open(&mut dev, 0, 2048, alg).unwrap();
        assert!(txns.is_empty());
        assert!(discarded);
    }
}
