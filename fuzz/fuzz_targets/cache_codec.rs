//! Snapshot index, block lookup and page round trips. Seeds omit the 8-byte header and 32-byte checksum.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|payload: &[u8]| {
  oxnote_store::fuzz_cache_payload(payload);
});
