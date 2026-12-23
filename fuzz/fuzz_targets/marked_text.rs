//! Arbitrary raw marked-text strings: reading, piece splitting, twin disambiguation, and editing round-trips.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
  oxnote_store::fuzz_marked_text(data);
});
