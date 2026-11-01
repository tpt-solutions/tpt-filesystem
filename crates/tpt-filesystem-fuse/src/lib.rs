// SPDX-License-Identifier: MIT OR Apache-2.0
//! FUSE driver for tpt-filesystem (SPEC.md section 13, primary Linux integration).
//!
//! The driver speaks the kernel's FUSE protocol directly, without a FUSE library, so the
//! dependency tree stays MIT-only (SPEC section 17, DEPENDENCIES.md). The layers:
//! - [`protocol`]: the kernel's wire format (ABI 7.31).
//! - [`server`]: applies requests to a volume and builds replies. Platform-neutral.
//! - [`attr`] and [`errno`]: attribute and error mapping.
//! - `mount` (Unix only): attaches `/dev/fuse` with `mount(2)` and serves it. The only
//!   module with `unsafe` code, which is one FFI call.

extern crate alloc;

pub mod attr;
pub mod errno;
pub mod protocol;
pub mod server;

#[cfg(unix)]
#[allow(unsafe_code)]
pub mod mount;
