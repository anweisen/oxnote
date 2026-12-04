//! Arbitrary text as a compact stroke-points string: decoding never panics, and whatever decodes is canonical and
//! encodes back to the same string.

#![no_main]

use libfuzzer_sys::fuzz_target;
use oxnote_store::points::{decode, encode};

fuzz_target!(|data: &[u8]| {
  let Ok(s) = std::str::from_utf8(data) else { return };
  if let Ok(points) = decode(s) {
    assert!(
      points.iter().all(|p| p.canonical() == *p),
      "decoded a point off the grid"
    );
    assert_eq!(encode(&points), s);
  }
});
