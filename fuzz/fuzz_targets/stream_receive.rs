#![no_main]
//! Feeds arbitrary bytes to `receive`. A malformed stream must be rejected with an error.

use libfuzzer_sys::fuzz_target;
use tpt_filesystem_core::send::receive;

mod common;

fuzz_target!(|data: &[u8]| {
    let mut input = data;
    let _ = receive(common::base_image(), "fuzzed", &mut input, 1);
});
