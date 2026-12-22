//! Arbitrary bytes as a PDF through `oxnote-pdf`: opening, page sizes, text and a tiny render return values or
//! errors, never panic (hayro panics are caught, but libFuzzer reports them, which is what we want to find).

#![no_main]

use libfuzzer_sys::fuzz_target;
use oxnote_pdf::{RenderRequest, open};

fuzz_target!(|data: &[u8]| {
  let Ok(file) = open(data.to_vec()) else { return };
  for i in 0..file.page_count().min(8) {
    if let Ok(size) = file.page_size(i) {
      assert!(size.width.is_finite() && size.height.is_finite() && size.width > 0.0 && size.height > 0.0);
    }
    let _ = file.text(i);
    let _ = file.lines(i);
    let _ = file.content_hash(i);
    let _ = file.render(i, &RenderRequest::page(0.05));
  }
});
