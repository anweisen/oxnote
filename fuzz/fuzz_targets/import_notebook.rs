//! Arbitrary bytes as a `.onetoc2` in an in-memory file set next to two real sections: exercises TOC parsing, the
//! resolution of (attacker-controlled) entry names against `MemoryFiles` and the fallback to the section files.

#![no_main]

use libfuzzer_sys::fuzz_target;
use oxnote_import_one::MemoryFiles;

const SECTIONS: [(&str, &[u8]); 2] = [
  (
    "New Section 1.one",
    include_bytes!("../../testdata/onenote-rs/New Section Group/New Section 1.one"),
  ),
  (
    "New Section 2.one",
    include_bytes!("../../testdata/onenote-rs/New Section Group/New Section 2.one"),
  ),
];

fuzz_target!(|data: &[u8]| {
  let mut files = MemoryFiles::new();
  files.insert("Nb/Open Notebook.onetoc2", data.to_vec()).unwrap();
  for (name, bytes) in SECTIONS {
    files.insert(&format!("Nb/{name}"), bytes.to_vec()).unwrap();
  }
  let _ = oxnote_import_one::import_files(&files);
});
