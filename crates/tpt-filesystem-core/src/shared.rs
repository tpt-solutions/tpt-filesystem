// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared access to one volume from several threads (SPEC.md Phase 2, serialized form).
//!
//! The store has one writer at a time, so a [`SharedVolume`] takes a lock for each operation.
//! Operations from different threads are serialized, and each one sees the state the previous
//! one left. Fine-grained per-node locking and snapshot-isolated transactions are not built.
//! They need copy-on-write root swapping and a lock hierarchy, which are later steps.

use std::sync::Mutex;

use crate::block::BlockDevice;
use crate::volume::Volume;

/// A volume that several threads may use. Each call to [`SharedVolume::with`] holds the lock for
/// its whole duration.
pub struct SharedVolume<D: BlockDevice> {
    inner: Mutex<Volume<D>>,
}

impl<D: BlockDevice> SharedVolume<D> {
    /// Wraps `volume` for shared use.
    pub fn new(volume: Volume<D>) -> Self {
        Self {
            inner: Mutex::new(volume),
        }
    }

    /// Runs `f` on the volume while holding the lock.
    ///
    /// # Panics
    ///
    /// Panics if another thread panicked while holding the lock. A panic in the middle of a
    /// volume operation can leave it half-changed, so later use is refused rather than risked.
    pub fn with<R>(&self, f: impl FnOnce(&mut Volume<D>) -> R) -> R {
        let mut guard = self.inner.lock().expect("volume lock poisoned by a panic");
        f(&mut guard)
    }

    /// Returns the volume, once no other handle is in use.
    pub fn into_inner(self) -> Volume<D> {
        self.inner
            .into_inner()
            .expect("volume lock poisoned by a panic")
    }
}
