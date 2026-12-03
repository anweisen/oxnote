//! Arbitrary bytes as a `.one` section: the importer must return an error or a notebook, never panic or hang.
//! Exporting the result also runs the Markdown/HTML/SVG writers on whatever the parser accepted.

#![no_main]

use libfuzzer_sys::fuzz_target;
use oxnote_export::{Format, Selection};

fuzz_target!(|data: &[u8]| {
  let Ok(import) = oxnote_import_one::import_section_bytes(data, "fuzz.one") else {
    return;
  };
  let out = std::env::temp_dir().join(format!("oxnote-fuzz-{}", std::process::id()));
  for format in [Format::Json, Format::Markdown, Format::Html] {
    let _ = oxnote_export::export(&import.notebook, &import.assets, Selection::Notebook, format, &out);
  }
  let _ = std::fs::remove_dir_all(&out);
});
